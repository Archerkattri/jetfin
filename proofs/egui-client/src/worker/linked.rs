//! FM-01 linked-server library and search integration.
//!
//! This module is the join between the multi-server scope model
//! ([`kattri_client_core::linked_scope`]) and the worker/UI:
//!
//! - the app owns one [`LinkedApp`]: the live [`ScopeBoundary`], the linked
//!   server list, the merged catalog and the pending read registry;
//! - a read is dispatched as one worker command carrying a
//!   [`LinkedServerTarget`] per server, each with the [`ScopeTag`] the result
//!   must echo;
//! - every page is checked against the live boundary, the request generation,
//!   the server's own tag and the request deadline before one item is merged.
//!   A stale, crossed, superseded or expired reply is refused with a typed
//!   [`LinkedError`] and cannot add a row.
//!
//! Pure: no I/O, clock, network, credentials or UI. The caller supplies the
//! monotonic tick and the per-server addresses, so every rule here is
//! testable without a server.

// Remaining accessors/variants are reserved for the next FM-01 slice
// (link persistence, mutation fan-out, Home section).
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kattri_client_core::linked_scope::{
    IngestOutcome, IngestRejection, LinkedServers, MAX_TITLE_CHARS, MediaCopy, MediaKind,
    MergeIndex, MergedGroup, MutationOutcome, ProfileKey, ProviderIds, ScopeBoundary, ScopeError,
    ScopeRejection, ScopeTag, ScopedItemId, ServerConnection, ServerKey, SkipReason, SyncRejection,
    UserDataIntent, UserDataKind, UserDataSnapshot, plan_user_data_sync,
};
use kattri_client_core::sync_fanout::{
    ServerSyncEntry, ServerSyncStatus, SyncFanoutPlan, SyncFanoutSummary, plan_sync_fanout,
    policy_from_settings,
};
use kattri_settings::SyncSettings;

use super::linked_sync_executor::{
    CROSS_SERVER_WRITES_ENABLED, PlannedSyncWrite, SyncFailure, SyncServerAddress, SyncSkipReason,
    SyncTarget, SyncTargetRequest, SyncTargetResult, SyncWriteExecutor, SyncWriteSummary,
};

/// Most servers one linked read fans out to. Matches the linked-server bound.
pub const MAX_READ_TARGETS: usize = 32;
/// Longest search term forwarded to a server.
pub const MAX_SEARCH_TERM_CHARS: usize = 128;
/// Longest item-type filter list accepted from the UI.
pub const MAX_TYPE_FILTERS: usize = 32;
/// Longest item-type name accepted in a filter.
pub const MAX_TYPE_NAME_CHARS: usize = 64;
/// Most reads one app keeps pending. Older reads are refused as superseded.
pub const MAX_PENDING_READS: usize = 8;
/// Default lifetime of one read, in caller ticks. A reply after it is refused.
pub const DEFAULT_READ_TTL_TICKS: u64 = 600;
/// Longest saved-sign-in scope forwarded to the worker.
pub const MAX_SAVED_SCOPE_CHARS: usize = 128;
/// Longest server address forwarded to the worker.
pub const MAX_SERVER_URL_BYTES: usize = 2048;
/// Longest display name kept on a target or badge.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;
/// Most library-container ids remembered for routing.
pub const MAX_CONTAINERS: usize = 1024;
/// Item types that are library containers, not playable media.
const CONTAINER_TYPES: [&str; 3] = ["CollectionFolder", "UserView", "Folder"];

/// Which catalog read a linked request belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkedReadKind {
    /// A cross-server search page.
    Search,
    /// A library page opened on one or more linked servers.
    Library,
}

/// Why a linked server was left out of a read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkedSkipReason {
    /// No saved address for the server.
    NoAddress,
    /// The saved token was refused; the server needs a sign-in.
    SignInRequired,
    /// The server is known unreachable; cached rows stay, no request is sent.
    Offline,
    /// The server is linked but this profile has no session epoch for it.
    NoSession,
}

impl LinkedSkipReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoAddress => "no address",
            Self::SignInRequired => "sign in",
            Self::Offline => "offline",
            Self::NoSession => "not connected",
        }
    }
}

/// One linked server left out of a read, with the reason shown as a chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedSkip {
    server: ServerKey,
    display_name: String,
    reason: LinkedSkipReason,
}

impl LinkedSkip {
    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn reason(&self) -> LinkedSkipReason {
        self.reason
    }

    pub fn chip(&self) -> String {
        format!("{}: {}", self.display_name, self.reason.label())
    }
}

/// Where one linked server lives. The URL is redacted from `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkedServerAddress {
    server: ServerKey,
    server_url: String,
    allow_insecure_remote_http: bool,
}

impl LinkedServerAddress {
    pub fn new(
        server: ServerKey,
        server_url: &str,
        allow_insecure_remote_http: bool,
    ) -> Result<Self, LinkedError> {
        let url = server_url.trim();
        if url.is_empty()
            || url.len() > MAX_SERVER_URL_BYTES
            || url.chars().any(char::is_control)
            || !(url.starts_with("http://") || url.starts_with("https://"))
        {
            return Err(LinkedError::InvalidAddress);
        }
        Ok(Self {
            server,
            server_url: url.to_owned(),
            allow_insecure_remote_http,
        })
    }

    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn server_url(&self) -> &str {
        &self.server_url
    }

    pub fn allow_insecure_remote_http(&self) -> bool {
        self.allow_insecure_remote_http
    }
}

impl fmt::Debug for LinkedServerAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LinkedServerAddress")
            .field("server", &self.server)
            .field("server_url", &"<redacted>")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .finish()
    }
}

/// One server a worker read must query, bound to the scope tag its reply must
/// carry.
///
/// `saved_scope` selects the per-profile, per-server, per-origin saved sign-in;
/// the token itself is never part of this value. The URL is redacted from
/// `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkedServerTarget {
    tag: ScopeTag,
    display_name: String,
    server_url: String,
    allow_insecure_remote_http: bool,
    saved_scope: String,
    /// Library id on this server, for a library read.
    parent_id: Option<String>,
}

impl LinkedServerTarget {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        tag: ScopeTag,
        display_name: &str,
        server_url: &str,
        allow_insecure_remote_http: bool,
        saved_scope: &str,
        parent_id: Option<&str>,
    ) -> Result<Self, LinkedError> {
        let name = display_name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_DISPLAY_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(LinkedError::InvalidTarget);
        }
        let scope = saved_scope.trim();
        if scope.is_empty()
            || scope.chars().count() > MAX_SAVED_SCOPE_CHARS
            || scope.chars().any(char::is_control)
        {
            return Err(LinkedError::InvalidTarget);
        }
        let address =
            LinkedServerAddress::new(tag.server().clone(), server_url, allow_insecure_remote_http)?;
        let parent = match parent_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => {
                // A library id is an item id: same bound and character rule.
                ScopedItemId::new(tag.server().clone(), id).map_err(LinkedError::Invalid)?;
                Some(id.to_owned())
            }
            None => None,
        };
        Ok(Self {
            tag,
            display_name: name.to_owned(),
            server_url: address.server_url,
            allow_insecure_remote_http,
            saved_scope: scope.to_owned(),
            parent_id: parent,
        })
    }

    pub fn tag(&self) -> &ScopeTag {
        &self.tag
    }

    pub fn server(&self) -> &ServerKey {
        self.tag.server()
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn server_url(&self) -> &str {
        &self.server_url
    }

    pub fn allow_insecure_remote_http(&self) -> bool {
        self.allow_insecure_remote_http
    }

    pub fn saved_scope(&self) -> &str {
        &self.saved_scope
    }

    pub fn parent_id(&self) -> Option<&str> {
        self.parent_id.as_deref()
    }
}

impl fmt::Debug for LinkedServerTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LinkedServerTarget")
            .field("tag", &self.tag)
            .field("display_name", &self.display_name)
            .field("server_url", &"<redacted>")
            .field(
                "allow_insecure_remote_http",
                &self.allow_insecure_remote_http,
            )
            .field("saved_scope", &self.saved_scope)
            .field("parent_id", &self.parent_id)
            .finish()
    }
}

/// One item as a server returned it, reduced to the fields the merge needs.
///
/// The worker converts its DTO into this shape, so the merge never depends on
/// the full API model and cannot keep a server's extra text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedItem {
    item_id: String,
    item_type: Option<String>,
    title: String,
    tmdb: Option<String>,
    imdb: Option<String>,
    tvdb: Option<String>,
    played: bool,
    favorite: bool,
}

impl LinkedItem {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        item_id: &str,
        item_type: Option<&str>,
        title: &str,
        tmdb: Option<&str>,
        imdb: Option<&str>,
        tvdb: Option<&str>,
        played: bool,
        favorite: bool,
    ) -> Result<Self, LinkedError> {
        let media_type = match item_type.map(str::trim).filter(|kind| !kind.is_empty()) {
            Some(kind) => {
                if kind.chars().count() > MAX_TYPE_NAME_CHARS || kind.chars().any(char::is_control)
                {
                    return Err(LinkedError::InvalidItem);
                }
                Some(kind.to_owned())
            }
            None => None,
        };
        Ok(Self {
            item_id: item_id.to_owned(),
            item_type: media_type,
            title: title.to_owned(),
            tmdb: tmdb.map(str::to_owned),
            imdb: imdb.map(str::to_owned),
            tvdb: tvdb.map(str::to_owned),
            played,
            favorite,
        })
    }

    pub fn item_id(&self) -> &str {
        &self.item_id
    }

    pub fn item_type(&self) -> Option<&str> {
        self.item_type.as_deref()
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// The merge kind. Jellyfin's audio, photo and playlist types have no
    /// cross-server provider namespace here, so they stay `Unknown` and group
    /// only by scoped id.
    pub fn media_kind(&self) -> MediaKind {
        match self.item_type.as_deref() {
            Some("Movie") => MediaKind::Movie,
            Some("Series") => MediaKind::Series,
            Some("Season") => MediaKind::Season,
            Some("Episode") => MediaKind::Episode,
            _ => MediaKind::Unknown,
        }
    }

    /// Whether this item answers a type filter. An item without a type is kept:
    /// absence is not a mismatch. An empty filter accepts everything.
    pub fn matches_types(&self, allowed: &[String]) -> bool {
        if allowed.is_empty() {
            return true;
        }
        match self.item_type.as_deref() {
            Some(kind) => allowed.iter().any(|candidate| candidate == kind),
            None => true,
        }
    }

    fn provider_ids(&self) -> Result<ProviderIds, ScopeError> {
        ProviderIds::new(
            self.tmdb.as_deref(),
            self.imdb.as_deref(),
            self.tvdb.as_deref(),
        )
    }

    fn user_data(&self) -> UserDataSnapshot {
        UserDataSnapshot::new(self.played, self.favorite)
    }
}

/// Why one server's read failed, as the worker reports it. Carries no server
/// text, URL or token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkedSearchError {
    /// No saved sign-in for this profile, server and origin.
    NoSavedSignIn,
    /// The saved token was refused; only this server needs a new sign-in.
    Expired,
    /// The server could not be reached.
    Unavailable,
    /// The server answered with an error.
    Refused,
    /// The reply did not have the expected shape.
    InvalidResponse,
    /// The merged catalog or the server list is at its bound.
    ItemLimit,
}

impl LinkedSearchError {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NoSavedSignIn => "sign in",
            Self::Expired => "sign in again",
            Self::Unavailable => "offline",
            Self::Refused => "server error",
            Self::InvalidResponse => "bad response",
            Self::ItemLimit => "result limit",
        }
    }

    /// Whether this failure ends the server's session epoch.
    pub const fn ends_session(self) -> bool {
        matches!(self, Self::Expired)
    }

    /// The connection state this failure proves, if any.
    pub const fn connection(self) -> Option<ServerConnection> {
        match self {
            Self::NoSavedSignIn | Self::Expired => Some(ServerConnection::SignInRequired),
            Self::Unavailable | Self::Refused | Self::InvalidResponse => {
                Some(ServerConnection::Offline)
            }
            // A full catalog is not evidence about the server.
            Self::ItemLimit => None,
        }
    }
}

impl fmt::Display for LinkedSearchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::NoSavedSignIn => "no saved sign-in for this server",
            Self::Expired => "the saved sign-in expired",
            Self::Unavailable => "the server could not be reached",
            Self::Refused => "the server refused the request",
            Self::InvalidResponse => "the server reply was not usable",
            Self::ItemLimit => "the result limit was reached",
        })
    }
}

/// A refused linked operation. Variants carry scope identities only: never a
// URL, token, title or server text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkedError {
    /// The tag no longer matches the live scope.
    StaleScope(ScopeRejection),
    /// A scope value (item id, provider id, title...) was invalid.
    Invalid(ScopeError),
    /// No profile is signed in.
    NotSignedIn,
    /// The request id is not pending (already finished, expired or never issued).
    UnknownRequest { request_id: u64 },
    /// A newer read replaced this one before its reply arrived.
    Superseded { request_id: u64 },
    /// The reply arrived after the request deadline.
    Expired { request_id: u64 },
    /// The server is not linked to this profile.
    ServerNotLinked { server: ServerKey },
    /// The server has no live session epoch.
    ServerUnsigned { server: ServerKey },
    /// The server is linked but not online, so it may not receive a mutation.
    ServerNotOnline { server: ServerKey },
    /// The server is linked but has no saved address to route a request to.
    ServerNoAddress { server: ServerKey },
    /// The reply's tag is not the one issued for this server.
    StaleTag { server: ServerKey },
    /// The reply claims one server and carries another server's work.
    CrossedServer {
        expected: ServerKey,
        received: ServerKey,
    },
    /// Every returned item had a media type the request did not ask for.
    MismatchedMediaType,
    /// A target, address or display name is malformed.
    InvalidTarget,
    /// A server address is malformed.
    InvalidAddress,
    /// An item's id or metadata is malformed.
    InvalidItem,
    /// More targets than [`MAX_READ_TARGETS`].
    TargetLimit,
    /// More pending reads than [`MAX_PENDING_READS`].
    RequestLimit,
    /// A read was issued with no usable target.
    NoTargets,
    /// The merged catalog reached its group bound.
    ItemLimit,
    /// One copy's provider ids disagree with an existing group.
    ConflictingMetadata,
}

impl fmt::Display for LinkedError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleScope(reason) => write!(formatter, "stale scope: {reason}"),
            Self::Invalid(error) => write!(formatter, "invalid scope value: {error}"),
            Self::NotSignedIn => formatter.write_str("no profile is signed in"),
            Self::UnknownRequest { request_id } => {
                write!(formatter, "read {request_id} is not pending")
            }
            Self::Superseded { request_id } => {
                write!(formatter, "read {request_id} was superseded")
            }
            Self::Expired { request_id } => write!(formatter, "read {request_id} expired"),
            Self::ServerNotLinked { server } => {
                write!(formatter, "server {server} is not linked to this profile")
            }
            Self::ServerUnsigned { server } => {
                write!(formatter, "server {server} has no live session")
            }
            Self::ServerNotOnline { server } => {
                write!(formatter, "server {server} is not online")
            }
            Self::ServerNoAddress { server } => {
                write!(formatter, "server {server} has no saved address")
            }
            Self::StaleTag { server } => {
                write!(formatter, "reply for server {server} carries an old tag")
            }
            Self::CrossedServer { expected, received } => write!(
                formatter,
                "reply was issued for {expected} but carries {received}"
            ),
            Self::MismatchedMediaType => {
                formatter.write_str("every item had an unexpected media type")
            }
            Self::InvalidTarget => formatter.write_str("the linked target is malformed"),
            Self::InvalidAddress => formatter.write_str("the server address is malformed"),
            Self::InvalidItem => formatter.write_str("the item metadata is malformed"),
            Self::TargetLimit => formatter.write_str("too many linked servers in one read"),
            Self::RequestLimit => formatter.write_str("too many linked reads are pending"),
            Self::NoTargets => formatter.write_str("no linked server can serve this read"),
            Self::ItemLimit => formatter.write_str("the merged catalog is full"),
            Self::ConflictingMetadata => {
                formatter.write_str("provider ids disagree with an existing group")
            }
        }
    }
}

impl std::error::Error for LinkedError {}

impl From<ScopeError> for LinkedError {
    fn from(error: ScopeError) -> Self {
        Self::Invalid(error)
    }
}

impl From<ScopeRejection> for LinkedError {
    fn from(error: ScopeRejection) -> Self {
        Self::StaleScope(error)
    }
}

/// The bounded set of targets and skips one read dispatches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedDispatch {
    request_id: u64,
    generation: u64,
    kind: LinkedReadKind,
    targets: Vec<LinkedServerTarget>,
    skipped: Vec<LinkedSkip>,
    deadline_tick: u64,
}

impl LinkedDispatch {
    pub fn request_id(&self) -> u64 {
        self.request_id
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn kind(&self) -> LinkedReadKind {
        self.kind
    }

    pub fn targets(&self) -> &[LinkedServerTarget] {
        &self.targets
    }

    pub fn skipped(&self) -> &[LinkedSkip] {
        &self.skipped
    }

    pub fn deadline_tick(&self) -> u64 {
        self.deadline_tick
    }
}

/// What one accepted page did to the merged catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedPage {
    request_id: u64,
    server: ServerKey,
    accepted: usize,
    dropped_media: usize,
    dropped_invalid: usize,
    overflow: usize,
    missing_provider: usize,
    finished: bool,
}

impl LinkedPage {
    pub fn request_id(&self) -> u64 {
        self.request_id
    }

    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn accepted(&self) -> usize {
        self.accepted
    }

    /// Items dropped because their media type was outside the request.
    pub fn dropped_media(&self) -> usize {
        self.dropped_media
    }

    /// Items dropped because their id or provider ids were malformed.
    pub fn dropped_invalid(&self) -> usize {
        self.dropped_invalid
    }

    /// Copies counted but not stored because their group was full.
    pub fn overflow(&self) -> usize {
        self.overflow
    }

    /// Accepted items that grouped only by scoped id (no provider id).
    pub fn missing_provider(&self) -> usize {
        self.missing_provider
    }

    /// Whether every target of the request has now answered.
    pub fn finished(&self) -> bool {
        self.finished
    }
}

/// What one failed server did to the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedFailure {
    request_id: u64,
    server: ServerKey,
    error: LinkedSearchError,
    finished: bool,
}

impl LinkedFailure {
    pub fn request_id(&self) -> u64 {
        self.request_id
    }

    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn error(&self) -> LinkedSearchError {
        self.error
    }

    pub fn finished(&self) -> bool {
        self.finished
    }
}

/// One server chip under a merged card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerBadge {
    server: ServerKey,
    label: String,
    connection: ServerConnection,
    primary: bool,
}

impl ServerBadge {
    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn connection(&self) -> ServerConnection {
        self.connection
    }

    pub fn primary(&self) -> bool {
        self.primary
    }

    /// Badge text, bounded by the linked display-name rule.
    pub fn text(&self) -> String {
        match self.connection {
            ServerConnection::Online => self.label.clone(),
            ServerConnection::Offline => format!("{} · offline", self.label),
            ServerConnection::SignInRequired => format!("{} · sign in", self.label),
            ServerConnection::Unknown => format!("{} · unknown", self.label),
        }
    }
}

/// Where a selected card must be opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedRoute {
    tag: ScopeTag,
    display_name: String,
    connection: ServerConnection,
}

impl LinkedRoute {
    pub fn tag(&self) -> &ScopeTag {
        &self.tag
    }

    pub fn server(&self) -> &ServerKey {
        self.tag.server()
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn connection(&self) -> ServerConnection {
        self.connection
    }

    pub fn badge(&self) -> String {
        format!("{} · {}", self.display_name, self.connection_label())
    }

    fn connection_label(&self) -> &'static str {
        match self.connection {
            ServerConnection::Online => "online",
            ServerConnection::Offline => "offline",
            ServerConnection::SignInRequired => "sign in",
            ServerConnection::Unknown => "unknown",
        }
    }
}

/// A playable merged item handed to the server that owns it.
///
/// The request carries identifiers only: the owning server key, that server's
/// item id and the display title. It holds no URL, token or session text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedPlayRequest {
    server: ServerKey,
    item_id: String,
    title: String,
}

impl LinkedPlayRequest {
    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn item_id(&self) -> &str {
        &self.item_id
    }

    pub fn title(&self) -> &str {
        &self.title
    }
}

/// One watched/favorite change made on the active server, fanned out to the
/// other explicitly linked servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedSyncDispatch {
    kind: UserDataKind,
    origin: ServerKey,
    item: ScopedItemId,
    desired: bool,
    plan: SyncFanoutPlan,
    targets: Vec<ServerKey>,
}

impl LinkedSyncDispatch {
    pub fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub fn origin(&self) -> &ServerKey {
        &self.origin
    }

    pub fn item(&self) -> &ScopedItemId {
        &self.item
    }

    pub fn desired(&self) -> bool {
        self.desired
    }

    /// The other linked servers this change must be written to, in link order.
    ///
    /// The origin is excluded and every server appears once. The list is
    /// bounded by the linked-server limit.
    pub fn targets(&self) -> &[ServerKey] {
        &self.targets
    }

    pub fn plan(&self) -> &SyncFanoutPlan {
        &self.plan
    }

    /// Fold one server result into its row.
    ///
    /// Returns the row's new status, or `None` when the result is for another
    /// action, an unknown server or a row that already has a result.
    pub fn record(&mut self, outcome: &MutationOutcome) -> Option<ServerSyncStatus> {
        if !self.plan.record(outcome) {
            return None;
        }
        let server = match outcome {
            MutationOutcome::Applied { server, .. }
            | MutationOutcome::Failed { server, .. }
            | MutationOutcome::Skipped { server, .. } => server,
        };
        self.plan.entry(server).map(ServerSyncEntry::status)
    }

    /// Whether every fan-out target has a result. The origin's own write is
    /// reported by the caller, so it is not required here.
    pub fn is_finished(&self) -> bool {
        self.targets.iter().all(|server| {
            self.plan
                .entry(server)
                .is_none_or(|entry| !entry.status().is_planned())
        })
    }

    pub fn summary(&self) -> SyncFanoutSummary {
        self.plan.summary()
    }

    pub fn summary_line(&self) -> String {
        self.plan.summary_line()
    }

    /// The display scope of this dispatch, without the origin row.
    pub fn scope(&self) -> LinkedSyncScope {
        LinkedSyncScope::from_plan(self.kind, &self.origin, &self.plan)
    }
}

/// What one sync switch covers right now, for the page description.
///
/// Counts are for the other linked servers only: the active server is the
/// origin and is always written by the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedSyncScope {
    kind: UserDataKind,
    origin: Option<ServerKey>,
    planned: usize,
    completed: usize,
    failed: usize,
    skipped: usize,
    disabled: usize,
}

impl LinkedSyncScope {
    fn empty(kind: UserDataKind) -> Self {
        Self {
            kind,
            origin: None,
            planned: 0,
            completed: 0,
            failed: 0,
            skipped: 0,
            disabled: 0,
        }
    }

    fn from_plan(kind: UserDataKind, origin: &ServerKey, plan: &SyncFanoutPlan) -> Self {
        let mut scope = Self {
            origin: Some(origin.clone()),
            ..Self::empty(kind)
        };
        for entry in plan.entries() {
            if entry.is_origin() {
                continue;
            }
            match entry.status() {
                ServerSyncStatus::Disabled => scope.disabled += 1,
                ServerSyncStatus::Skipped(_) => scope.skipped += 1,
                ServerSyncStatus::Planned => scope.planned += 1,
                ServerSyncStatus::Ok => scope.completed += 1,
                ServerSyncStatus::Failed => scope.failed += 1,
            }
        }
        scope
    }

    pub fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub fn origin(&self) -> Option<&ServerKey> {
        self.origin.as_ref()
    }

    pub fn planned(&self) -> usize {
        self.planned
    }

    pub fn completed(&self) -> usize {
        self.completed
    }

    pub fn failed(&self) -> usize {
        self.failed
    }

    pub fn skipped(&self) -> usize {
        self.skipped
    }

    pub fn disabled(&self) -> usize {
        self.disabled
    }

    /// One bounded line describing the planned and completed scope.
    pub fn label(&self) -> String {
        let kind = match self.kind {
            UserDataKind::Watched => "Watched",
            UserDataKind::Favorite => "Favorites",
        };
        match self.origin {
            None => format!("{kind}: no active linked server, so nothing is planned."),
            Some(_) => format!(
                "{kind}: {} planned, {} completed, {} failed, {} skipped, {} disabled on other linked servers.",
                self.planned, self.completed, self.failed, self.skipped, self.disabled
            ),
        }
    }
}

/// What one recorded target result did to a dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkedSyncRecord {
    /// The result belongs to this dispatch and was stored.
    Accepted {
        write: PlannedSyncWrite,
        outcome: Result<(), SyncFailure>,
    },
    /// This target already has a final result.
    Duplicate,
    /// The server is not part of this dispatch.
    UnknownTarget,
    /// The target's session generation moved on.
    StaleGeneration,
    /// The dispatch belongs to another profile.
    StaleProfile,
    /// The result belongs to another request id.
    StaleRequest,
}

/// One bounded cross-server watched/favorite write batch.
///
/// Built only after the origin write succeeded. It carries the verified
/// equivalent item id per target (from the merged group, never the origin id),
/// the target session generation the plan was made under, and the per-target
/// routing the worker needs. Results are accepted once per target and only for
/// the same request, profile and generation.
#[derive(Clone, Debug)]
pub(crate) struct LinkedSyncWriteDispatch {
    request_id: u64,
    profile: ProfileKey,
    origin: ServerKey,
    origin_item_id: String,
    kind: UserDataKind,
    desired: bool,
    opted_in: bool,
    gate_enabled: bool,
    targets: BTreeMap<ServerKey, SyncTargetRequest>,
    results: BTreeMap<ServerKey, (SyncTargetResult, u8)>,
    skipped: Vec<(ServerKey, SyncSkipReason)>,
    names: BTreeMap<ServerKey, String>,
}

impl LinkedSyncWriteDispatch {
    pub fn request_id(&self) -> u64 {
        self.request_id
    }

    pub fn profile(&self) -> &ProfileKey {
        &self.profile
    }

    pub fn origin(&self) -> &ServerKey {
        &self.origin
    }

    pub fn origin_item_id(&self) -> &str {
        &self.origin_item_id
    }

    pub fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub fn desired(&self) -> bool {
        self.desired
    }

    /// Whether the user explicitly turned this sync switch on.
    pub fn opted_in(&self) -> bool {
        self.opted_in
    }

    /// Whether the production write gate was open when this was planned.
    pub fn gate_enabled(&self) -> bool {
        self.gate_enabled
    }

    pub fn target_count(&self) -> usize {
        self.targets.len()
    }

    pub fn has_writes(&self) -> bool {
        !self.targets.is_empty()
    }

    pub fn skipped(&self) -> &[(ServerKey, SyncSkipReason)] {
        &self.skipped
    }

    /// The per-target work for the worker, in server order.
    pub fn requests(&self) -> Vec<SyncTargetRequest> {
        self.targets.values().cloned().collect()
    }

    pub fn is_finished(&self) -> bool {
        self.targets
            .keys()
            .all(|server| self.results.contains_key(server))
    }

    pub fn pending(&self) -> usize {
        self.targets.len().saturating_sub(self.results.len())
    }

    /// Record one worker result after re-checking every scope component.
    pub fn record_result(
        &mut self,
        request_id: u64,
        profile: &ProfileKey,
        server: &ServerKey,
        generation: u64,
        result: SyncTargetResult,
        attempts: u8,
    ) -> LinkedSyncRecord {
        if request_id != self.request_id {
            return LinkedSyncRecord::StaleRequest;
        }
        if profile != &self.profile {
            return LinkedSyncRecord::StaleProfile;
        }
        let Some(target) = self.targets.get(server) else {
            return LinkedSyncRecord::UnknownTarget;
        };
        if target.generation() != generation {
            return LinkedSyncRecord::StaleGeneration;
        }
        if self.results.contains_key(server) {
            return LinkedSyncRecord::Duplicate;
        }
        self.results.insert(server.clone(), (result, attempts));
        LinkedSyncRecord::Accepted {
            write: PlannedSyncWrite {
                origin: self.origin.clone(),
                target: server.clone(),
                kind: self.kind,
                target_item_id: target.target_item_id().to_owned(),
                desired: self.desired,
                expected_generation: generation,
            },
            outcome: match result {
                SyncTargetResult::Applied => Ok(()),
                SyncTargetResult::Failed(failure) => Err(failure),
            },
        }
    }

    /// An honest, bounded line for the user. Names are the profile's own
    /// server display names, already length- and control-checked.
    pub fn summary_line(&self) -> String {
        let action = match self.kind {
            UserDataKind::Watched => "Watched",
            UserDataKind::Favorite => "Favorites",
        };
        if self.targets.is_empty() {
            return format!("{action}: no other linked server was changed.");
        }
        let applied = self
            .results
            .values()
            .filter(|(result, _)| *result == SyncTargetResult::Applied)
            .count();
        let failed: Vec<&ServerKey> = self
            .results
            .iter()
            .filter_map(|(server, (result, _))| result.failure().map(|_| server))
            .collect();
        let pending = self.pending();
        let mut line = format!("{action}: {applied} updated");
        if !failed.is_empty() {
            line.push_str(&format!(", {} failed", failed.len()));
        }
        if pending > 0 {
            line.push_str(&format!(", {pending} not confirmed"));
        }
        line.push('.');
        if !failed.is_empty() {
            line.push_str(" Failed:");
            for (index, server) in failed.iter().enumerate() {
                let name = self
                    .names
                    .get(*server)
                    .map(String::as_str)
                    .unwrap_or("linked server");
                if index > 0 {
                    line.push(',');
                }
                line.push(' ');
                line.push_str(name);
                if let Some((_, (result, attempts))) =
                    self.results.iter().find(|(key, _)| key == server)
                    && let Some(failure) = result.failure()
                {
                    line.push_str(&format!(
                        " ({}, {} attempt{})",
                        failure.label(),
                        attempts,
                        if *attempts == 1 { "" } else { "s" }
                    ));
                }
            }
        }
        if !failed.is_empty() || pending > 0 {
            line.push_str(" Unconfirmed servers were left unchanged.");
        }
        line
    }

    /// Why nothing was sent, when nothing was.
    pub fn notice(&self) -> Option<String> {
        if self
            .skipped
            .iter()
            .any(|(_, reason)| *reason == SyncSkipReason::ProductionGateDisabled)
        {
            return Some(
                "Changes apply only to the active server. Other servers stay unchanged.".to_owned(),
            );
        }
        if !self.opted_in {
            return Some("Cross-server sync is off for this profile.".to_owned());
        }
        if self.skipped.is_empty() {
            return None;
        }
        let mut line = String::from("Cross-server sync skipped:");
        for (index, (server, reason)) in self.skipped.iter().enumerate() {
            let name = self
                .names
                .get(server)
                .map(String::as_str)
                .unwrap_or("linked server");
            line.push_str(if index == 0 { " " } else { ", " });
            line.push_str(name);
            line.push_str(" (");
            line.push_str(reason.label());
            line.push(')');
        }
        Some(line)
    }
}

/// One request still waiting for at least one server.
#[derive(Clone, Debug)]
struct PendingRead {
    kind: LinkedReadKind,
    allowed_types: Vec<String>,
    expected: BTreeMap<ServerKey, ScopeTag>,
    pending: BTreeSet<ServerKey>,
    deadline_tick: u64,
    expired: bool,
}

impl PendingRead {
    fn is_finished(&self) -> bool {
        self.pending.is_empty()
    }
}

/// The app-side linked catalog: boundary, links, merged index and pending reads.
///
/// One instance per app. Every method that reacts to an asynchronous result
/// re-checks the live boundary first, so a delayed reply can never touch the
/// index or a connection badge.
#[derive(Clone, Debug)]
pub struct LinkedApp {
    boundary: ScopeBoundary,
    links: LinkedServers,
    index: MergeIndex,
    addresses: BTreeMap<ServerKey, LinkedServerAddress>,
    /// Saved sign-in scope per server, because one profile can keep a
    /// different remembered user per server.
    saved_scopes: BTreeMap<ServerKey, String>,
    /// Scoped ids known to be library containers, for routing a press.
    containers: BTreeSet<ScopedItemId>,
    pending: BTreeMap<u64, PendingRead>,
    /// Newest request per read kind. One search box means a new term replaces
    /// the previous search even when the text differs.
    latest: BTreeMap<LinkedReadKind, u64>,
    /// Cross-server write state: gate, duplicate suppression and per-target results.
    sync_executor: SyncWriteExecutor,
    generation: u64,
    now_tick: u64,
}

impl LinkedApp {
    pub fn new(profile: ProfileKey) -> Self {
        Self {
            boundary: ScopeBoundary::new(),
            links: LinkedServers::new(profile.clone()),
            index: MergeIndex::new(profile),
            addresses: BTreeMap::new(),
            saved_scopes: BTreeMap::new(),
            containers: BTreeSet::new(),
            pending: BTreeMap::new(),
            latest: BTreeMap::new(),
            sync_executor: SyncWriteExecutor::new(),
            generation: 0,
            now_tick: 0,
        }
    }

    pub fn profile(&self) -> &ProfileKey {
        self.index.profile()
    }

    pub fn boundary(&self) -> &ScopeBoundary {
        &self.boundary
    }

    pub fn links(&self) -> &LinkedServers {
        &self.links
    }

    pub fn index(&self) -> &MergeIndex {
        &self.index
    }

    pub fn now_tick(&self) -> u64 {
        self.now_tick
    }

    /// Advance the caller's monotonic clock. A smaller value is ignored.
    pub fn tick(&mut self, now_tick: u64) {
        self.now_tick = self.now_tick.max(now_tick);
    }

    /// Switch profile: every session, link, address and merged row is dropped.
    /// Returns whether the profile changed.
    pub fn switch_profile(&mut self, profile: ProfileKey) -> bool {
        let changed =
            self.boundary.switch_profile(profile.clone()) || self.index.profile() != &profile;
        if self.index.profile() != &profile {
            self.index = MergeIndex::new(profile.clone());
        }
        if self.links.profile() != &profile {
            self.links = LinkedServers::new(profile);
        }
        if changed {
            self.addresses.clear();
            self.saved_scopes.clear();
            self.containers.clear();
            // Confirmed writes are scope-bound; a new profile must not inherit them.
            self.sync_executor = SyncWriteExecutor::new();
            // Pending reads stay so a late reply is refused with the precise
            // scope reason instead of an unknown-request error. They are
            // bounded and the oldest is dropped by the next read.
            self.latest.clear();
        }
        changed
    }

    /// Sign one server in. The first server of a profile becomes active; a
    /// later one keeps the current active server.
    ///
    /// Repeating the call for a live server is a no-op on the epoch, so a
    /// per-frame join cannot invalidate its own in-flight reads.
    pub fn sign_in(
        &mut self,
        server: ServerKey,
        display_name: &str,
        user_id: Option<&str>,
        connection: ServerConnection,
    ) -> Result<ScopeTag, LinkedError> {
        let profile = self.index.profile().clone();
        if self.boundary.profile() != Some(&profile) {
            self.boundary.switch_profile(profile.clone());
        }
        let previous = self.boundary.active().cloned();
        if !self.boundary.has_session(&server) {
            self.boundary.signed_in(profile, server.clone());
        }
        if let Some(previous) = previous
            && previous != server
        {
            self.boundary.switch_server(previous);
        }
        // The first link fixes the badge name. A later rename keeps it rather
        // than unlinking (which would disturb the active server).
        if self.links.get(&server).is_none() {
            self.links
                .link(linked_entry(&server, display_name, user_id)?)?;
        }
        self.links.set_connection(&server, connection)?;
        self.boundary
            .tag_for(&server)
            .ok_or(LinkedError::NotSignedIn)
    }

    /// The user switched the active server. Routing only: every epoch stays.
    pub fn set_active(&mut self, server: &ServerKey) -> Result<(), LinkedError> {
        if !self.links.is_linked(server) {
            return Err(LinkedError::ServerNotLinked {
                server: server.clone(),
            });
        }
        self.boundary.switch_server(server.clone());
        Ok(())
    }

    /// The active session ended. Links stay (the user may sign in again), but
    /// no pending read may be applied afterwards.
    pub fn sign_out(&mut self) {
        self.boundary.sign_out();
        self.pending.clear();
        self.latest.clear();
        self.clear_results();
        self.sync_executor = SyncWriteExecutor::new();
        for entry in self.links.entries().to_vec() {
            let _ = self
                .links
                .set_connection(entry.server(), ServerConnection::Unknown);
        }
    }

    /// One server's saved sign-in expired. Only its session and connection
    /// change; other servers keep theirs.
    pub fn server_expired(&mut self, server: &ServerKey) {
        let _ = self.boundary.server_signed_out(server);
        let _ = self
            .links
            .set_connection(server, ServerConnection::SignInRequired);
        self.sync_executor = SyncWriteExecutor::new();
        for read in self.pending.values_mut() {
            read.pending.remove(server);
        }
    }

    /// Remove one linked server and its merged rows.
    pub fn unlink(&mut self, server: &ServerKey) -> Result<(), LinkedError> {
        self.links
            .unlink(server)
            .map_err(|_| LinkedError::ServerNotLinked {
                server: server.clone(),
            })?;
        self.boundary.server_signed_out(server);
        self.addresses.remove(server);
        self.saved_scopes.remove(server);
        self.containers.retain(|item| item.server() != server);
        self.sync_executor = SyncWriteExecutor::new();
        self.index.retain_linked(&self.links);
        for read in self.pending.values_mut() {
            read.expected.remove(server);
            read.pending.remove(server);
        }
        Ok(())
    }

    pub fn set_connection(
        &mut self,
        server: &ServerKey,
        connection: ServerConnection,
    ) -> Result<(), LinkedError> {
        self.links
            .set_connection(server, connection)
            .map_err(|_| LinkedError::ServerNotLinked {
                server: server.clone(),
            })
    }

    pub fn has_session(&self, server: &ServerKey) -> bool {
        self.boundary.has_session(server)
    }

    pub fn tag_for(&self, server: &ServerKey) -> Option<ScopeTag> {
        self.boundary.tag_for(server)
    }

    /// Replace the saved server addresses. Entries for unlinked servers are
    /// dropped; a linked server without an address is skipped by a read.
    pub fn set_addresses(&mut self, addresses: Vec<LinkedServerAddress>) {
        self.addresses.clear();
        for address in addresses {
            if self.links.is_linked(&address.server) {
                self.addresses.insert(address.server.clone(), address);
            }
        }
    }

    /// Record the saved sign-in scope of one server. The worker binds it to
    /// the server id and origin when it builds the credential key.
    pub fn set_saved_scope(&mut self, server: ServerKey, scope: &str) -> Result<(), LinkedError> {
        let scope = scope.trim();
        if scope.is_empty()
            || scope.chars().count() > MAX_SAVED_SCOPE_CHARS
            || scope.chars().any(char::is_control)
        {
            return Err(LinkedError::InvalidTarget);
        }
        self.saved_scopes.insert(server, scope.to_owned());
        Ok(())
    }

    /// Drop merged rows and container knowledge before a different search or
    /// library view starts. Links and sessions stay.
    pub fn clear_results(&mut self) {
        self.pending.clear();
        self.latest.clear();
        self.index.clear();
        self.containers.clear();
    }

    /// Issue one linked read over every linked server that can answer.
    ///
    /// The returned dispatch is the worker command payload. Every target's tag
    /// is the live tag for that server; a reply echoing anything else is
    /// refused by [`Self::accept_page`]. `exclude` leaves one server to the
    /// caller's dedicated path (the active server's normal catalog read).
    #[allow(clippy::too_many_arguments)]
    pub fn begin_read(
        &mut self,
        request_id: u64,
        kind: LinkedReadKind,
        term: &str,
        allowed_types: Vec<String>,
        parent_ids: &BTreeMap<ServerKey, String>,
        ttl_ticks: u64,
        exclude: Option<&ServerKey>,
    ) -> Result<LinkedDispatch, LinkedError> {
        let profile = self.index.profile().clone();
        if self.boundary.profile() != Some(&profile) {
            return Err(LinkedError::NotSignedIn);
        }
        if self.pending.contains_key(&request_id) {
            return Err(LinkedError::RequestLimit);
        }
        if self.pending.len() >= MAX_PENDING_READS {
            // Drop the oldest read: its replies can no longer be applied.
            if let Some(oldest) = self.pending.keys().next().copied() {
                self.pending.remove(&oldest);
            }
        }
        let term = term.trim();
        if term.chars().count() > MAX_SEARCH_TERM_CHARS || term.chars().any(char::is_control) {
            return Err(LinkedError::InvalidItem);
        }
        if kind == LinkedReadKind::Search && term.chars().count() < 2 {
            return Err(LinkedError::InvalidItem);
        }
        if allowed_types.len() > MAX_TYPE_FILTERS {
            return Err(LinkedError::TargetLimit);
        }
        for kind_name in &allowed_types {
            if kind_name.is_empty()
                || kind_name.chars().count() > MAX_TYPE_NAME_CHARS
                || kind_name.chars().any(char::is_control)
            {
                return Err(LinkedError::InvalidItem);
            }
        }

        let mut targets = Vec::new();
        let mut skipped = Vec::new();
        let mut expected = BTreeMap::new();
        for entry in self.links.entries() {
            let server = entry.server();
            if exclude == Some(server) {
                continue;
            }
            // A library read is addressed only to servers that have that
            // library: other servers' roots would otherwise mix into it.
            if !parent_ids.is_empty() && !parent_ids.contains_key(server) {
                continue;
            }
            let display_name = entry.display_name().to_owned();
            let Some(tag) = self.boundary.tag_for(server) else {
                skipped.push(LinkedSkip {
                    server: server.clone(),
                    display_name,
                    reason: LinkedSkipReason::NoSession,
                });
                continue;
            };
            if entry.connection() == ServerConnection::SignInRequired {
                skipped.push(LinkedSkip {
                    server: server.clone(),
                    display_name,
                    reason: LinkedSkipReason::SignInRequired,
                });
                continue;
            }
            // Retry servers previously marked Offline on explicit reads so a
            // transient outage can recover without unlinking and relinking.
            let Some(address) = self.addresses.get(server) else {
                skipped.push(LinkedSkip {
                    server: server.clone(),
                    display_name,
                    reason: LinkedSkipReason::NoAddress,
                });
                continue;
            };
            if targets.len() >= MAX_READ_TARGETS {
                return Err(LinkedError::TargetLimit);
            }
            let parent = parent_ids.get(server).map(String::as_str);
            let saved_scope = self
                .saved_scopes
                .get(server)
                .cloned()
                .unwrap_or_else(|| saved_scope_for(&profile));
            let target = LinkedServerTarget::new(
                tag.clone(),
                &display_name,
                address.server_url(),
                address.allow_insecure_remote_http(),
                &saved_scope,
                parent,
            )?;
            expected.insert(server.clone(), tag);
            targets.push(target);
        }
        if targets.is_empty() {
            return Err(LinkedError::NoTargets);
        }

        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        let deadline_tick = self.now_tick.saturating_add(ttl_ticks.max(1));
        self.latest.insert(kind, request_id);
        self.pending.insert(
            request_id,
            PendingRead {
                kind,
                allowed_types,
                expected,
                pending: targets
                    .iter()
                    .map(|target| target.server().clone())
                    .collect(),
                deadline_tick,
                expired: false,
            },
        );
        Ok(LinkedDispatch {
            request_id,
            generation,
            kind,
            targets,
            skipped,
            deadline_tick,
        })
    }

    /// Accept one server page. Every check runs before one item is merged.
    ///
    /// `origin` is the server the page actually came from (the worker's session
    /// identity), not the tag it was requested under. A page whose origin does
    /// not match its tag is a crossed response and is refused.
    pub fn accept_page(
        &mut self,
        request_id: u64,
        tag: &ScopeTag,
        origin: &ServerKey,
        items: Vec<LinkedItem>,
    ) -> Result<LinkedPage, LinkedError> {
        if origin != tag.server() {
            return Err(LinkedError::CrossedServer {
                expected: tag.server().clone(),
                received: origin.clone(),
            });
        }
        self.check_reply(request_id, tag)?;
        let Some(read) = self.pending.get_mut(&request_id) else {
            return Err(LinkedError::UnknownRequest { request_id });
        };
        read.pending.remove(tag.server());
        let allowed_types = read.allowed_types.clone();
        let finished = read.is_finished();
        let total = items.len();

        let mut accepted = 0;
        let mut dropped_media = 0;
        let mut dropped_invalid = 0;
        let mut overflow = 0;
        let mut missing_provider = 0;
        for item in items {
            if !item.matches_types(&allowed_types) {
                dropped_media += 1;
                continue;
            }
            let scoped = match ScopedItemId::new(tag.server().clone(), &item.item_id) {
                Ok(scoped) => scoped,
                Err(_) => {
                    dropped_invalid += 1;
                    continue;
                }
            };
            if item
                .item_type
                .as_deref()
                .is_some_and(|kind| CONTAINER_TYPES.contains(&kind))
                && self.containers.len() < MAX_CONTAINERS
            {
                self.containers.insert(scoped.clone());
            }
            let providers = match item.provider_ids() {
                Ok(providers) => providers,
                Err(_) => {
                    dropped_invalid += 1;
                    continue;
                }
            };
            if providers.best().is_none() {
                missing_provider += 1;
            }
            let copy = match MediaCopy::new(scoped, providers, &item.title, item.user_data())
                .map(|copy| copy.with_media(item.media_kind()))
            {
                Ok(copy) => copy,
                Err(_) => {
                    dropped_invalid += 1;
                    continue;
                }
            };
            match self.index.ingest(tag, &self.boundary, &self.links, copy) {
                IngestOutcome::NewGroup(_)
                | IngestOutcome::JoinedGroup(_)
                | IngestOutcome::UpdatedCopy(_) => accepted += 1,
                IngestOutcome::CopyOverflow(_) => overflow += 1,
                IngestOutcome::GroupLimit => return Err(LinkedError::ItemLimit),
                IngestOutcome::Rejected(rejection) => match rejection {
                    IngestRejection::StaleScope => {
                        return Err(LinkedError::StaleScope(ScopeRejection::Server {
                            issued: tag.server().clone(),
                        }));
                    }
                    IngestRejection::ProfileMismatch => {
                        return Err(LinkedError::StaleScope(ScopeRejection::Profile {
                            issued: tag.profile().clone(),
                            current: self.boundary.profile().cloned(),
                        }));
                    }
                    IngestRejection::ServerNotLinked => {
                        return Err(LinkedError::ServerNotLinked {
                            server: tag.server().clone(),
                        });
                    }
                    // The copy is scoped to the tag's server, so the model cannot
                    // see a different one here; the origin check above owns that.
                    IngestRejection::ItemServerMismatch => return Err(LinkedError::InvalidItem),
                    IngestRejection::ConflictingProviderIds => {
                        dropped_invalid += 1;
                    }
                },
            }
        }
        if total > 0 && accepted == 0 && dropped_media == total {
            return Err(LinkedError::MismatchedMediaType);
        }
        if finished {
            self.pending.remove(&request_id);
        }
        // An accepted page proves the server answered, so a later playback or
        // mutation route may treat it as online.
        let _ = self
            .links
            .set_connection(tag.server(), ServerConnection::Online);
        Ok(LinkedPage {
            request_id,
            server: tag.server().clone(),
            accepted,
            dropped_media,
            dropped_invalid,
            overflow,
            missing_provider,
            finished,
        })
    }

    /// Record one server's typed failure. Only that server's connection badge
    /// changes; the other targets and already merged rows stay.
    pub fn fail_read(
        &mut self,
        request_id: u64,
        tag: &ScopeTag,
        error: LinkedSearchError,
    ) -> Result<LinkedFailure, LinkedError> {
        self.check_reply(request_id, tag)?;
        let Some(read) = self.pending.get_mut(&request_id) else {
            return Err(LinkedError::UnknownRequest { request_id });
        };
        read.pending.remove(tag.server());
        let finished = read.is_finished();
        if finished {
            self.pending.remove(&request_id);
        }
        if let Some(connection) = error.connection() {
            let _ = self.links.set_connection(tag.server(), connection);
        }
        if error.ends_session() {
            self.boundary.server_signed_out(tag.server());
        }
        Ok(LinkedFailure {
            request_id,
            server: tag.server().clone(),
            error,
            finished,
        })
    }

    /// The shared pre-merge gate: request, deadline, generation and scope.
    fn check_reply(&mut self, request_id: u64, tag: &ScopeTag) -> Result<(), LinkedError> {
        let now = self.now_tick;
        let Some(read) = self.pending.get_mut(&request_id) else {
            return Err(LinkedError::UnknownRequest { request_id });
        };
        if read.expired || now > read.deadline_tick {
            read.expired = true;
            return Err(LinkedError::Expired { request_id });
        }
        // Scope first: after a profile switch or sign-out the reason must say
        // so, not merely that a newer request exists.
        self.boundary.check(tag)?;
        let expected = read.expected.get(tag.server()).cloned();
        let Some(expected) = expected else {
            return Err(LinkedError::ServerUnsigned {
                server: tag.server().clone(),
            });
        };
        if &expected != tag {
            return Err(LinkedError::StaleTag {
                server: tag.server().clone(),
            });
        }
        if !self.links.is_linked(tag.server()) {
            return Err(LinkedError::ServerNotLinked {
                server: tag.server().clone(),
            });
        }
        if self.latest.get(&read.kind) != Some(&request_id) {
            return Err(LinkedError::Superseded { request_id });
        }
        Ok(())
    }

    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Whether a scoped id is a library container, so a press opens it as a
    /// library instead of a playable item.
    pub fn is_container(&self, item: &ScopedItemId) -> bool {
        self.containers.contains(item)
    }

    /// The merged groups, in first-seen order.
    pub fn groups(&self) -> &[kattri_client_core::linked_scope::MergedGroup] {
        self.index.groups()
    }

    /// One merged group per scoped copy, for a page of linked results.
    pub fn group_for(
        &self,
        item: &ScopedItemId,
    ) -> Option<&kattri_client_core::linked_scope::MergedGroup> {
        self.index.group_for(item)
    }

    pub fn badge(&self, server: &ServerKey) -> Option<ServerBadge> {
        let entry = self.links.get(server)?;
        Some(ServerBadge {
            server: server.clone(),
            label: entry.display_name().to_owned(),
            connection: entry.connection(),
            primary: self.links.active() == Some(server),
        })
    }

    /// One badge per server holding a copy of this group, in copy order.
    pub fn group_badges(
        &self,
        group: &kattri_client_core::linked_scope::MergedGroup,
    ) -> Vec<ServerBadge> {
        group
            .servers()
            .into_iter()
            .filter_map(|server| self.badge(server))
            .collect()
    }

    /// Where a card from another server must be opened. The route is live only
    /// while the boundary still holds the tag.
    pub fn route_item(&self, item: &ScopedItemId) -> Result<LinkedRoute, LinkedError> {
        if !self.links.is_linked(item.server()) {
            return Err(LinkedError::ServerNotLinked {
                server: item.server().clone(),
            });
        }
        let tag =
            self.boundary
                .tag_for(item.server())
                .ok_or_else(|| LinkedError::ServerUnsigned {
                    server: item.server().clone(),
                })?;
        let entry = self
            .links
            .get(item.server())
            .ok_or_else(|| LinkedError::ServerNotLinked {
                server: item.server().clone(),
            })?;
        Ok(LinkedRoute {
            tag,
            display_name: entry.display_name().to_owned(),
            connection: entry.connection(),
        })
    }

    /// Where the primary copy of a merged group must be opened.
    pub fn route_group(
        &self,
        group: &kattri_client_core::linked_scope::MergedGroup,
    ) -> Result<LinkedRoute, LinkedError> {
        let primary = group.primary().ok_or(LinkedError::InvalidItem)?;
        self.route_item(primary.item())
    }

    /// Authorize one playback or mutation route for a linked item.
    ///
    /// `origin` is the server identity the caller's command will be sent to.
    /// The item must be scoped to exactly that server, that server must still
    /// be linked with a live session, and it must be online: `Unknown`,
    /// `Offline` and `SignInRequired` never receive a mutation. A crossed item
    /// (an id from one server carried under another) is refused before any
    /// routing.
    pub fn authorize(
        &self,
        item: &ScopedItemId,
        origin: &ServerKey,
    ) -> Result<LinkedRoute, LinkedError> {
        if item.server() != origin {
            return Err(LinkedError::CrossedServer {
                expected: item.server().clone(),
                received: origin.clone(),
            });
        }
        let route = self.route_item(item)?;
        if !route.connection.can_mutate() {
            return Err(LinkedError::ServerNotOnline {
                server: origin.clone(),
            });
        }
        Ok(route)
    }

    /// Authorize the primary copy of a merged group for playback or mutation.
    pub fn authorize_group(
        &self,
        group: &kattri_client_core::linked_scope::MergedGroup,
    ) -> Result<LinkedRoute, LinkedError> {
        let primary = group.primary().ok_or(LinkedError::InvalidItem)?;
        self.authorize(primary.item(), primary.item().server())
    }

    /// Authorize a group for an action started from `origin`, such as the
    /// server of the open library. The primary copy must be scoped to that same
    /// server, so a merged row can never be routed to a different origin.
    pub fn authorize_group_from(
        &self,
        group: &kattri_client_core::linked_scope::MergedGroup,
        origin: &ServerKey,
    ) -> Result<LinkedRoute, LinkedError> {
        let primary = group.primary().ok_or(LinkedError::InvalidItem)?;
        self.authorize(primary.item(), origin)
    }

    /// Build the owner-bound play handoff for one merged item.
    ///
    /// `origin` is the server of the open linked library, when there is one: a
    /// row scoped to another server is a crossed result and is refused. The
    /// owning server must still be linked with a live session, be online and
    /// have a saved address. The request carries only identifiers.
    pub fn begin_playback(
        &self,
        item: &ScopedItemId,
        title: &str,
        origin: Option<&ServerKey>,
    ) -> Result<LinkedPlayRequest, LinkedError> {
        if let Some(origin) = origin
            && origin != item.server()
        {
            return Err(LinkedError::CrossedServer {
                expected: item.server().clone(),
                received: origin.clone(),
            });
        }
        self.authorize(item, item.server())?;
        if !self.addresses.contains_key(item.server()) {
            return Err(LinkedError::ServerNoAddress {
                server: item.server().clone(),
            });
        }
        let title = title.trim();
        if title.chars().count() > MAX_TITLE_CHARS || title.chars().any(char::is_control) {
            return Err(LinkedError::InvalidItem);
        }
        Ok(LinkedPlayRequest {
            server: item.server().clone(),
            item_id: item.item().to_owned(),
            title: title.to_owned(),
        })
    }

    /// Plan one watched/favorite change made on the active server.
    ///
    /// The origin is written by the caller. The returned dispatch names only
    /// the other explicitly linked servers the persisted switch allows: the
    /// plan is built from `self.links`, so an unlinked server can never be a
    /// target, and the origin is removed and de-duplicated explicitly.
    pub fn begin_sync(
        &self,
        settings: &SyncSettings,
        kind: UserDataKind,
        item: &ScopedItemId,
        desired: bool,
    ) -> Result<LinkedSyncDispatch, LinkedError> {
        let origin = self
            .links
            .active()
            .cloned()
            .ok_or(LinkedError::NotSignedIn)?;
        if item.server() != &origin {
            return Err(LinkedError::CrossedServer {
                expected: origin,
                received: item.server().clone(),
            });
        }
        if !self.boundary.has_session(&origin) {
            return Err(LinkedError::ServerUnsigned { server: origin });
        }
        let plan = plan_sync_fanout(settings, &self.links, kind, &origin);
        let mut seen = BTreeSet::new();
        let targets = plan
            .planned()
            .filter(|server| *server != &origin)
            .filter(|server| seen.insert((*server).clone()))
            .cloned()
            .collect();
        Ok(LinkedSyncDispatch {
            kind,
            origin,
            item: item.clone(),
            desired,
            plan,
            targets,
        })
    }

    /// Plan one cross-server write for a merged item after the origin write
    /// succeeded. Production uses the disabled gate; `with_gate` is the seam
    /// the isolated two-server checks drive.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_sync_write(
        &mut self,
        request_id: u64,
        settings: &SyncSettings,
        kind: UserDataKind,
        group: &MergedGroup,
        source: &ScopedItemId,
        desired: bool,
        origin_confirmed: bool,
    ) -> Result<LinkedSyncWriteDispatch, LinkedError> {
        self.begin_sync_write_with_gate(
            request_id,
            settings,
            kind,
            group,
            source,
            desired,
            origin_confirmed,
            CROSS_SERVER_WRITES_ENABLED,
        )
    }

    /// The gate-explicit seam for isolated two-server checks. Production must
    /// call [`Self::begin_sync_write`], whose gate is `false`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin_sync_write_with_gate(
        &mut self,
        request_id: u64,
        settings: &SyncSettings,
        kind: UserDataKind,
        group: &MergedGroup,
        source: &ScopedItemId,
        desired: bool,
        origin_confirmed: bool,
        gate_enabled: bool,
    ) -> Result<LinkedSyncWriteDispatch, LinkedError> {
        let profile = self.index.profile().clone();
        let Some(boundary_profile) = self.boundary.profile().cloned() else {
            return Err(LinkedError::NotSignedIn);
        };
        if boundary_profile != profile
            || group.profile() != &profile
            || self.links.profile() != &profile
        {
            return Err(LinkedError::StaleScope(ScopeRejection::Profile {
                issued: group.profile().clone(),
                current: self.boundary.profile().cloned(),
            }));
        }
        let origin = self
            .links
            .active()
            .cloned()
            .ok_or(LinkedError::NotSignedIn)?;
        if source.server() != &origin {
            return Err(LinkedError::CrossedServer {
                expected: origin.clone(),
                received: source.server().clone(),
            });
        }
        if !self.boundary.has_session(&origin) {
            return Err(LinkedError::ServerUnsigned {
                server: origin.clone(),
            });
        }
        let intent = UserDataIntent::new(kind, source.clone(), desired);
        let policy = policy_from_settings(settings);
        let planned =
            plan_user_data_sync(&self.boundary, &self.links, &policy, group, &intent, false);
        if let Some(rejection) = planned.rejection() {
            return Err(match rejection {
                SyncRejection::SignedOut => LinkedError::NotSignedIn,
                SyncRejection::ProfileMismatch => {
                    LinkedError::StaleScope(ScopeRejection::Profile {
                        issued: group.profile().clone(),
                        current: self.boundary.profile().cloned(),
                    })
                }
                SyncRejection::SourceNotInGroup => LinkedError::InvalidItem,
                SyncRejection::SourceServerMismatch => LinkedError::CrossedServer {
                    expected: origin.clone(),
                    received: source.server().clone(),
                },
                SyncRejection::StaleSource => LinkedError::StaleScope(ScopeRejection::Server {
                    issued: source.server().clone(),
                }),
            });
        }
        // Explicit opt-in: an unset switch keeps its page default for display,
        // but a cross-server write needs the user's stored `true`.
        let opted_in = match kind {
            UserDataKind::Watched => settings.watched() == Some(true),
            UserDataKind::Favorite => settings.favorites() == Some(true),
        };
        let mut targets = Vec::new();
        let mut generations = BTreeMap::new();
        let mut routes = BTreeMap::new();
        let mut skipped = Vec::new();
        for mutation in planned.mutations() {
            let server = mutation.server().clone();
            if server == origin {
                continue;
            }
            let generation = mutation.target().epoch().get();
            if self.boundary.epoch_for(&server) != Some(mutation.target().epoch()) {
                skipped.push((server, SyncSkipReason::StaleSessionGeneration));
                continue;
            }
            let Some(address) = self.addresses.get(&server) else {
                skipped.push((server, SyncSkipReason::NoAddress));
                continue;
            };
            let address =
                SyncServerAddress::new(address.server_url(), address.allow_insecure_remote_http())
                    .map_err(|_| LinkedError::InvalidTarget)?;
            let saved_scope = self
                .saved_scopes
                .get(&server)
                .cloned()
                .unwrap_or_else(|| saved_scope_for(&profile));
            let request = SyncTargetRequest::new(
                request_id,
                profile.clone(),
                origin.clone(),
                source.item(),
                kind,
                desired,
                server.clone(),
                mutation.item().item(),
                generation,
                mutation.target().clone(),
                address,
                &saved_scope,
            )
            .map_err(|_| LinkedError::InvalidTarget)?;
            routes.insert(server.clone(), request);
            generations.insert(server.clone(), generation);
            targets.push(SyncTarget {
                server,
                // The merged group is the proof: this is the copy's own id on
                // that server, never the origin id.
                equivalent_item_id: Some(mutation.item().item().to_owned()),
                authenticated: true,
                session_generation: generation,
            });
        }
        for skip in planned.skipped() {
            skipped.push((skip.server().clone(), map_plan_skip(skip.reason())));
        }
        let plan = self.sync_executor.plan_with_gate(
            gate_enabled,
            &origin,
            origin_confirmed,
            opted_in,
            kind,
            desired,
            &generations,
            &targets,
        );
        let mut dispatched = BTreeMap::new();
        for write in &plan.writes {
            if let Some(request) = routes.remove(&write.target) {
                dispatched.insert(write.target.clone(), request);
            }
        }
        skipped.extend(plan.skipped);
        let names = self
            .links
            .entries()
            .iter()
            .map(|entry| (entry.server().clone(), entry.display_name().to_owned()))
            .collect();
        Ok(LinkedSyncWriteDispatch {
            request_id,
            profile,
            origin,
            origin_item_id: source.item().to_owned(),
            kind,
            desired,
            opted_in,
            gate_enabled,
            targets: dispatched,
            results: BTreeMap::new(),
            skipped,
            names,
        })
    }

    /// Fold one worker result into the executor's duplicate and retry state.
    pub(crate) fn record_sync_write(
        &mut self,
        write: PlannedSyncWrite,
        outcome: Result<(), String>,
    ) -> SyncWriteSummary {
        self.sync_executor.record_results(vec![(write, outcome)])
    }

    /// Forget duplicate suppression after a batch was abandoned. Writes are
    /// idempotent absolute state, so a later duplicate is safe; a stuck
    /// in-flight entry would suppress a needed retry forever.
    pub(crate) fn reset_sync_executor(&mut self) {
        self.sync_executor = SyncWriteExecutor::new();
    }

    /// Resolve one switch's current fan-out scope for the page description.
    pub fn sync_scope(&self, settings: &SyncSettings, kind: UserDataKind) -> LinkedSyncScope {
        match self.links.active() {
            Some(origin) => {
                let plan = plan_sync_fanout(settings, &self.links, kind, origin);
                LinkedSyncScope::from_plan(kind, origin, &plan)
            }
            None => LinkedSyncScope::empty(kind),
        }
    }

    /// Route a group to a specific copy, for a badge press.
    pub fn route_copy(&self, copy: &MediaCopy) -> Result<LinkedRoute, LinkedError> {
        self.route_item(copy.item())
    }
}

fn linked_entry(
    server: &ServerKey,
    display_name: &str,
    user_id: Option<&str>,
) -> Result<kattri_client_core::linked_scope::LinkedServer, LinkedError> {
    kattri_client_core::linked_scope::LinkedServer::new(server.clone(), display_name, user_id)
        .map_err(LinkedError::Invalid)
}

/// Fold a planner skip into the executor's fixed skip vocabulary.
fn map_plan_skip(reason: SkipReason) -> SyncSkipReason {
    match reason {
        SkipReason::SyncDisabled => SyncSkipReason::NotOptedIn,
        SkipReason::NotTargeted => SyncSkipReason::NotTargeted,
        SkipReason::NotLinked => SyncSkipReason::TargetNotAuthenticated,
        SkipReason::Offline => SyncSkipReason::Offline,
        SkipReason::ConnectionUnknown => SyncSkipReason::ConnectionUnknown,
        SkipReason::SignInRequired => SyncSkipReason::SignInRequired,
        SkipReason::AlreadyInState => SyncSkipReason::AlreadyInState,
        SkipReason::Duplicate => SyncSkipReason::DuplicateWrite,
        SkipReason::StaleSession => SyncSkipReason::StaleSession,
        SkipReason::PlanLimit => SyncSkipReason::PlanLimit,
    }
}

/// The saved sign-in scope for a profile. The worker appends the server id and
/// origin binding when it builds the credential key.
pub fn saved_scope_for(profile: &ProfileKey) -> String {
    profile.as_str().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kattri_client_core::linked_scope::{GroupKey, MutationFailure, ProviderKind};

    const GUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const GUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const GUID_C: &str = "01234567-89ab-4def-8123-456789abcdef";

    fn server(guid: &str) -> ServerKey {
        ServerKey::from_guid(guid).expect("valid server guid")
    }

    fn profile(name: &str) -> ProfileKey {
        ProfileKey::parse(name).expect("valid profile")
    }

    fn signed_in_app(servers: &[&ServerKey]) -> LinkedApp {
        let mut app = LinkedApp::new(profile("default"));
        for (index, server) in servers.iter().enumerate() {
            app.sign_in(
                (*server).clone(),
                &format!("Server {}", index + 1),
                None,
                ServerConnection::Online,
            )
            .expect("sign in");
            app.set_addresses(
                servers
                    .iter()
                    .map(|server| {
                        LinkedServerAddress::new((*server).clone(), "https://media.example", false)
                            .expect("address")
                    })
                    .collect(),
            );
        }
        app
    }

    fn item(id: &str, kind: Option<&str>, tmdb: Option<&str>, title: &str) -> LinkedItem {
        LinkedItem::new(id, kind, title, tmdb, None, None, false, false).expect("item")
    }

    fn search(app: &mut LinkedApp, request_id: u64, term: &str) -> LinkedDispatch {
        app.begin_read(
            request_id,
            LinkedReadKind::Search,
            term,
            vec!["Movie".to_owned(), "Series".to_owned()],
            &BTreeMap::new(),
            DEFAULT_READ_TTL_TICKS,
            None,
        )
        .expect("dispatch")
    }

    fn accept(
        app: &mut LinkedApp,
        request: u64,
        tag: &ScopeTag,
        items: Vec<LinkedItem>,
    ) -> Result<LinkedPage, LinkedError> {
        let origin = tag.server().clone();
        app.accept_page(request, tag, &origin, items)
    }

    fn target_tag(_app: &LinkedApp, dispatch: &LinkedDispatch, server: &ServerKey) -> ScopeTag {
        dispatch
            .targets()
            .iter()
            .find(|target| target.server() == server)
            .expect("target")
            .tag()
            .clone()
    }

    #[test]
    fn colliding_raw_ids_on_two_servers_stay_two_cards() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        accept(
            &mut app,
            1,
            &tag_a,
            vec![item("same-id", Some("Movie"), None, "A")],
        )
        .expect("page a");
        accept(
            &mut app,
            1,
            &tag_b,
            vec![item("same-id", Some("Movie"), None, "B")],
        )
        .expect("page b");
        assert_eq!(app.groups().len(), 2);
        let servers: Vec<&ServerKey> = app
            .groups()
            .iter()
            .map(|group| group.primary().expect("copy").item().server())
            .collect();
        assert!(servers.contains(&&a) && servers.contains(&&b));
    }

    #[test]
    fn the_same_media_merges_by_provider_and_carries_both_badges() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        accept(
            &mut app,
            1,
            &tag_a,
            vec![item("a-1", Some("Movie"), Some("603"), "The Matrix")],
        )
        .expect("page a");
        accept(
            &mut app,
            1,
            &tag_b,
            vec![item("b-9", Some("Movie"), Some("603"), "Matrix, The")],
        )
        .expect("page b");
        assert_eq!(app.groups().len(), 1);
        let group = &app.groups()[0];
        assert_eq!(group.copies().len(), 2);
        let badges = app.group_badges(group);
        assert_eq!(badges.len(), 2);
        assert!(
            badges
                .iter()
                .all(|badge| badge.connection() == ServerConnection::Online)
        );
        assert!(matches!(group.key(), GroupKey::Provider { .. }));
    }

    #[test]
    fn missing_provider_ids_never_group_by_title() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        let page = app
            .accept_page(
                1,
                &tag_a,
                &a,
                vec![item("a-1", Some("Movie"), None, "Same Title")],
            )
            .expect("page a");
        assert_eq!(page.missing_provider(), 1);
        accept(
            &mut app,
            1,
            &tag_b,
            vec![item("b-1", Some("Movie"), None, "Same Title")],
        )
        .expect("page b");
        assert_eq!(app.groups().len(), 2);
        assert!(
            app.groups()
                .iter()
                .all(|group| matches!(group.key(), GroupKey::Scoped(_)))
        );
    }

    #[test]
    fn provider_priority_is_tmdb_then_imdb_then_tvdb() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        let imdb_only = LinkedItem::new(
            "a-1",
            Some("Movie"),
            "A",
            None,
            Some("tt0133093"),
            None,
            false,
            false,
        )
        .expect("item");
        let tmdb_only = LinkedItem::new(
            "b-1",
            Some("Movie"),
            "B",
            Some("603"),
            None,
            None,
            false,
            false,
        )
        .expect("item");
        accept(&mut app, 1, &tag_a, vec![imdb_only]).expect("a");
        accept(&mut app, 1, &tag_b, vec![tmdb_only]).expect("b");
        // Different namespaces do not merge, and each keeps its own card.
        assert_eq!(app.groups().len(), 2);
        let mut kinds: Vec<ProviderKind> = app
            .groups()
            .iter()
            .flat_map(|group| {
                group
                    .copies()
                    .iter()
                    .flat_map(|copy| copy.provider_ids().all())
            })
            .map(|provider| provider.kind())
            .collect();
        kinds.sort();
        assert_eq!(kinds, [ProviderKind::Tmdb, ProviderKind::Imdb]);
    }

    #[test]
    fn a_crossed_server_reply_is_refused_before_the_merge() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        // B's page delivered under A's tag: the tag is live, but the page came
        // from B, so the transport origin check refuses it before the merge.
        let crossed = LinkedItem::new("b-item", Some("Movie"), "B", None, None, None, false, false)
            .expect("item");
        let result = app.accept_page(1, &tag_a, &b, vec![crossed]);
        assert_eq!(
            result,
            Err(LinkedError::CrossedServer {
                expected: a.clone(),
                received: b.clone()
            })
        );
        assert!(app.groups().is_empty());
        // The genuine B page still merges.
        accept(
            &mut app,
            1,
            &tag_b,
            vec![
                LinkedItem::new("b-item", Some("Movie"), "B", None, None, None, false, false)
                    .expect("item"),
            ],
        )
        .expect("b");
        assert_eq!(app.groups().len(), 1);
    }

    #[test]
    fn each_servers_tag_only_finishes_its_own_target() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        // B's tag completes B only: A is still pending, so the read is not done.
        assert!(!accept(&mut app, 1, &tag_b, vec![]).expect("b").finished());
        assert_eq!(app.pending_len(), 1);
        assert!(accept(&mut app, 1, &tag_a, vec![]).expect("a").finished());
        assert_eq!(app.pending_len(), 0);
    }

    #[test]
    fn a_reply_after_re_sign_in_is_refused() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let old_tag = target_tag(&app, &dispatch, &a);
        // Token expires and the user signs in again: same profile and server,
        // newer epoch.
        app.server_expired(&a);
        app.sign_in(a.clone(), "Server 1", None, ServerConnection::Online)
            .expect("sign in again");
        let result = accept(
            &mut app,
            1,
            &old_tag,
            vec![item("x", Some("Movie"), None, "X")],
        );
        assert!(matches!(result, Err(LinkedError::StaleScope(_))));
        assert!(app.groups().is_empty());
    }

    #[test]
    fn a_reply_after_a_profile_switch_is_refused() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let old_tag = target_tag(&app, &dispatch, &a);
        app.switch_profile(profile("kids"));
        let result = accept(
            &mut app,
            1,
            &old_tag,
            vec![item("x", Some("Movie"), None, "X")],
        );
        assert!(matches!(result, Err(LinkedError::StaleScope(_))));
        assert!(app.groups().is_empty());
    }

    #[test]
    fn a_reply_after_the_deadline_is_refused() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        app.tick(dispatch.deadline_tick() + 1);
        let result = accept(&mut app, 1, &tag, vec![item("x", Some("Movie"), None, "X")]);
        assert_eq!(result, Err(LinkedError::Expired { request_id: 1 }));
        assert!(app.groups().is_empty());
    }

    #[test]
    fn a_reply_for_a_superseded_term_is_refused() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let first = search(&mut app, 1, "matrix");
        let old_tag = target_tag(&app, &first, &a);
        let _second = search(&mut app, 2, "alien");
        let result = accept(
            &mut app,
            1,
            &old_tag,
            vec![item("x", Some("Movie"), None, "X")],
        );
        assert_eq!(result, Err(LinkedError::Superseded { request_id: 1 }));
        assert!(app.groups().is_empty());
    }

    #[test]
    fn an_unknown_request_is_refused() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        let result = accept(&mut app, 9, &tag, vec![]);
        assert_eq!(result, Err(LinkedError::UnknownRequest { request_id: 9 }));
    }

    #[test]
    fn mismatched_media_types_are_dropped_and_an_all_wrong_page_is_an_error() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        let result = accept(
            &mut app,
            1,
            &tag,
            vec![
                item("music-1", Some("Audio"), None, "Song"),
                item("photo-1", Some("Photo"), None, "Picture"),
            ],
        );
        assert_eq!(result, Err(LinkedError::MismatchedMediaType));
        assert!(app.groups().is_empty());
    }

    #[test]
    fn a_mixed_page_keeps_only_the_requested_types() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        let page = app
            .accept_page(
                1,
                &tag,
                &a,
                vec![
                    item("movie-1", Some("Movie"), None, "Film"),
                    item("music-1", Some("Audio"), None, "Song"),
                ],
            )
            .expect("page");
        assert_eq!(page.accepted(), 1);
        assert_eq!(page.dropped_media(), 1);
        assert_eq!(app.groups().len(), 1);
    }

    #[test]
    fn one_failed_server_does_not_remove_the_other_servers_rows() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        accept(
            &mut app,
            1,
            &tag_a,
            vec![item("a-1", Some("Movie"), None, "A")],
        )
        .expect("a");
        let failure = app
            .fail_read(1, &tag_b, LinkedSearchError::Unavailable)
            .expect("failure");
        assert!(failure.finished());
        assert_eq!(app.groups().len(), 1);
        assert_eq!(
            app.badge(&b).expect("badge").connection(),
            ServerConnection::Offline
        );
        assert_eq!(
            app.badge(&a).expect("badge").connection(),
            ServerConnection::Online
        );
        assert_eq!(app.pending_len(), 0);
    }

    #[test]
    fn an_expired_token_ends_only_that_servers_session() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_b = target_tag(&app, &dispatch, &b);
        app.fail_read(1, &tag_b, LinkedSearchError::Expired)
            .expect("failure");
        assert!(!app.has_session(&b));
        assert!(app.has_session(&a));
        assert_eq!(
            app.badge(&b).expect("badge").connection(),
            ServerConnection::SignInRequired
        );
    }

    #[test]
    fn offline_servers_are_retried_on_explicit_reads_and_recover_when_online() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        app.set_connection(&b, ServerConnection::Offline)
            .expect("set");
        let dispatch = search(&mut app, 1, "movie");
        assert_eq!(dispatch.targets().len(), 2);
        assert!(dispatch.skipped().is_empty());
        let tag_b = target_tag(&app, &dispatch, &b);
        accept(
            &mut app,
            1,
            &tag_b,
            vec![item("b-1", Some("Movie"), None, "Recovered")],
        )
        .expect("b recovers");
        assert_eq!(
            app.links().get(&b).expect("entry").connection(),
            ServerConnection::Online
        );
    }

    #[test]
    fn routing_returns_the_owning_server_and_refuses_unlinked_items() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_b = target_tag(&app, &dispatch, &b);
        accept(
            &mut app,
            1,
            &tag_b,
            vec![item("b-1", Some("Movie"), None, "B")],
        )
        .expect("b");
        let scoped = ScopedItemId::new(b.clone(), "b-1").expect("scoped");
        let route = app.route_item(&scoped).expect("route");
        assert_eq!(route.server(), &b);
        assert!(route.badge().contains("Server 2"));

        let stranger = server(GUID_C);
        let orphan = ScopedItemId::new(stranger.clone(), "c-1").expect("scoped");
        assert_eq!(
            app.route_item(&orphan),
            Err(LinkedError::ServerNotLinked { server: stranger })
        );
    }

    #[test]
    fn mutation_routing_refuses_a_crossed_origin() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let app = signed_in_app(&[&a, &b]);
        let item_a = ScopedItemId::new(a.clone(), "a-1").expect("scoped");
        assert_eq!(
            app.authorize(&item_a, &b),
            Err(LinkedError::CrossedServer {
                expected: a,
                received: b,
            })
        );
    }

    #[test]
    fn mutation_routing_refuses_a_server_that_is_not_online() {
        let a = server(GUID_A);
        let mut app = LinkedApp::new(profile("default"));
        app.sign_in(a.clone(), "Bedroom", None, ServerConnection::Offline)
            .expect("sign in");
        let item = ScopedItemId::new(a.clone(), "a-1").expect("scoped");
        assert_eq!(
            app.authorize(&item, &a),
            Err(LinkedError::ServerNotOnline { server: a.clone() })
        );
        app.set_connection(&a, ServerConnection::Online)
            .expect("mark online");
        assert_eq!(app.authorize(&item, &a).expect("route").server(), &a);
    }

    #[test]
    fn mutation_routing_refuses_a_session_that_ended() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let item = ScopedItemId::new(a.clone(), "a-1").expect("scoped");
        assert!(app.authorize(&item, &a).is_ok());
        app.server_expired(&a);
        assert_eq!(
            app.authorize(&item, &a),
            Err(LinkedError::ServerUnsigned { server: a })
        );
    }

    #[test]
    fn an_accepted_page_marks_the_server_online_for_mutations() {
        let a = server(GUID_A);
        let mut app = LinkedApp::new(profile("default"));
        app.sign_in(a.clone(), "Bedroom", None, ServerConnection::Unknown)
            .expect("sign in");
        let item = ScopedItemId::new(a.clone(), "a-1").expect("scoped");
        assert_eq!(
            app.authorize(&item, &a),
            Err(LinkedError::ServerNotOnline { server: a.clone() })
        );
        app.set_addresses(vec![
            LinkedServerAddress::new(a.clone(), "https://media.example", false).expect("address"),
        ]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        accept(&mut app, 1, &tag, Vec::new()).expect("page");
        assert_eq!(app.authorize(&item, &a).expect("route").server(), &a);
    }

    #[test]
    fn mutation_routing_authorizes_a_merged_group_primary() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        accept(
            &mut app,
            1,
            &tag,
            vec![item("a-1", Some("Movie"), None, "A")],
        )
        .expect("page");
        let group = app.groups().first().cloned().expect("group");
        assert_eq!(
            app.authorize_group(&group).expect("authorized").server(),
            &a
        );
        assert_eq!(
            app.authorize_group_from(&group, &b),
            Err(LinkedError::CrossedServer {
                expected: a,
                received: b,
            })
        );
    }

    #[test]
    fn a_target_carries_the_scope_and_never_debugs_its_url() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let target = &dispatch.targets()[0];
        assert_eq!(target.tag().server(), &a);
        assert_eq!(target.saved_scope(), "default");
        let debug = format!("{target:?}");
        assert!(!debug.contains("media.example"));
        assert!(debug.contains("redacted"));
    }

    #[test]
    fn addresses_are_validated_and_bounded() {
        let a = server(GUID_A);
        assert!(LinkedServerAddress::new(a.clone(), "", false).is_err());
        assert!(LinkedServerAddress::new(a.clone(), "ftp://host", false).is_err());
        assert!(LinkedServerAddress::new(a, "https://media.example", false).is_ok());
        let long = format!("https://{}", "a".repeat(MAX_SERVER_URL_BYTES));
        let a = server(GUID_A);
        assert!(LinkedServerAddress::new(a, &long, false).is_err());
    }

    #[test]
    fn the_pending_registry_is_bounded_and_drops_the_oldest() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        for request in 0..(MAX_PENDING_READS as u64 + 2) {
            search(&mut app, request, &format!("term-{request}"));
        }
        assert_eq!(app.pending_len(), MAX_PENDING_READS);
        let dispatch = search(&mut app, 99, "latest");
        let tag = target_tag(&app, &dispatch, &a);
        // The oldest reads were dropped, so their reply is unknown now.
        assert_eq!(
            accept(&mut app, 0, &tag, vec![]),
            Err(LinkedError::UnknownRequest { request_id: 0 })
        );
        assert!(accept(&mut app, 99, &tag, vec![]).is_ok());
    }

    #[test]
    fn a_read_with_no_usable_target_is_refused() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        app.set_connection(&a, ServerConnection::SignInRequired)
            .expect("set");
        let result = app.begin_read(
            1,
            LinkedReadKind::Search,
            "movie",
            Vec::new(),
            &BTreeMap::new(),
            DEFAULT_READ_TTL_TICKS,
            None,
        );
        assert_eq!(result, Err(LinkedError::NoTargets));
    }

    #[test]
    fn a_short_search_term_is_refused() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let result = app.begin_read(
            1,
            LinkedReadKind::Search,
            "x",
            Vec::new(),
            &BTreeMap::new(),
            DEFAULT_READ_TTL_TICKS,
            None,
        );
        assert_eq!(result, Err(LinkedError::InvalidItem));
    }

    #[test]
    fn a_library_read_carries_the_per_server_parent_id() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let mut parents = BTreeMap::new();
        parents.insert(a.clone(), "library-a".to_owned());
        parents.insert(b.clone(), "library-b".to_owned());
        let dispatch = app
            .begin_read(
                1,
                LinkedReadKind::Library,
                "",
                Vec::new(),
                &parents,
                DEFAULT_READ_TTL_TICKS,
                None,
            )
            .expect("dispatch");
        let target_a = dispatch
            .targets()
            .iter()
            .find(|target| target.server() == &a)
            .expect("a");
        let target_b = dispatch
            .targets()
            .iter()
            .find(|target| target.server() == &b)
            .expect("b");
        assert_eq!(target_a.parent_id(), Some("library-a"));
        assert_eq!(target_b.parent_id(), Some("library-b"));

        // A library that only one server has is read from that server only.
        let mut one = BTreeMap::new();
        one.insert(b.clone(), "library-b".to_owned());
        let dispatch = app
            .begin_read(
                2,
                LinkedReadKind::Library,
                "",
                Vec::new(),
                &one,
                DEFAULT_READ_TTL_TICKS,
                None,
            )
            .expect("dispatch");
        assert_eq!(dispatch.targets().len(), 1);
        assert_eq!(dispatch.targets()[0].server(), &b);
    }

    #[test]
    fn signing_in_again_for_one_server_keeps_the_others_epoch() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let epoch_a = app.tag_for(&a).expect("a").epoch();
        let epoch_b = app.tag_for(&b).expect("b").epoch();
        app.sign_in(b.clone(), "Server 2", None, ServerConnection::Online)
            .expect("repeat");
        assert_eq!(app.tag_for(&a).expect("a").epoch(), epoch_a);
        assert_eq!(app.tag_for(&b).expect("b").epoch(), epoch_b);
    }

    #[test]
    fn an_item_without_a_type_is_not_a_media_type_mismatch() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        let page = app
            .accept_page(1, &tag, &a, vec![item("x", None, None, "Untyped")])
            .expect("page");
        assert_eq!(page.accepted(), 1);
        assert_eq!(page.dropped_media(), 0);
    }

    #[test]
    fn the_page_reports_when_every_target_answered() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let dispatch = search(&mut app, 1, "movie");
        let tag_a = target_tag(&app, &dispatch, &a);
        let tag_b = target_tag(&app, &dispatch, &b);
        assert!(!accept(&mut app, 1, &tag_a, vec![]).expect("a").finished());
        assert!(accept(&mut app, 1, &tag_b, vec![]).expect("b").finished());
        assert_eq!(app.pending_len(), 0);
    }

    #[test]
    fn a_switched_profile_starts_with_empty_links_and_index() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = search(&mut app, 1, "movie");
        let tag = target_tag(&app, &dispatch, &a);
        accept(&mut app, 1, &tag, vec![item("x", Some("Movie"), None, "X")]).expect("page");
        assert_eq!(app.groups().len(), 1);
        assert!(app.switch_profile(profile("kids")));
        assert!(app.groups().is_empty());
        assert!(app.links().is_empty());
        assert!(!app.has_session(&a));
        assert!(!app.switch_profile(profile("kids")));
    }

    #[test]
    fn the_active_server_can_be_excluded_from_a_linked_read() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        app.set_active(&a).expect("active");
        let dispatch = app
            .begin_read(
                1,
                LinkedReadKind::Search,
                "movie",
                Vec::new(),
                &BTreeMap::new(),
                DEFAULT_READ_TTL_TICKS,
                Some(&a),
            )
            .expect("dispatch");
        assert_eq!(dispatch.targets().len(), 1);
        assert_eq!(dispatch.targets()[0].server(), &b);
    }

    #[test]
    fn a_target_uses_the_saved_scope_recorded_for_its_server() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        app.set_saved_scope(a.clone(), "default::alice")
            .expect("scope");
        app.set_saved_scope(b.clone(), "default::bob")
            .expect("scope");
        let dispatch = search(&mut app, 1, "movie");
        let scope = |server: &ServerKey| {
            dispatch
                .targets()
                .iter()
                .find(|target| target.server() == server)
                .expect("target")
                .saved_scope()
                .to_owned()
        };
        assert_eq!(scope(&a), "default::alice");
        assert_eq!(scope(&b), "default::bob");
    }

    #[test]
    fn a_library_container_is_remembered_for_routing() {
        let a = server(GUID_A);
        let mut app = signed_in_app(&[&a]);
        let dispatch = app
            .begin_read(
                1,
                LinkedReadKind::Library,
                "",
                Vec::new(),
                &BTreeMap::new(),
                DEFAULT_READ_TTL_TICKS,
                None,
            )
            .expect("dispatch");
        let tag = target_tag(&app, &dispatch, &a);
        accept(
            &mut app,
            1,
            &tag,
            vec![item("library-1", Some("CollectionFolder"), None, "Movies")],
        )
        .expect("page");
        let scoped = ScopedItemId::new(a, "library-1").expect("scoped");
        assert!(app.is_container(&scoped));
        let playable = ScopedItemId::new(server(GUID_A), "movie-1").expect("scoped");
        assert!(!app.is_container(&playable));
    }
    #[test]
    fn review_late_library_must_not_enter_new_search() {
        let b = server(GUID_B);
        let mut app = signed_in_app(&[&b]);
        let library = app
            .begin_read(
                1,
                LinkedReadKind::Library,
                "",
                vec![],
                &BTreeMap::new(),
                DEFAULT_READ_TTL_TICKS,
                None,
            )
            .unwrap();
        let tag = target_tag(&app, &library, &b);
        app.clear_results();
        let _ = search(&mut app, 2, "specific search");
        let response = accept(
            &mut app,
            1,
            &tag,
            vec![item("old", Some("Movie"), None, "unrelated")],
        );
        assert!(
            response.is_err() && app.groups().is_empty(),
            "old library response accepted={}, visible groups={}",
            response.is_ok(),
            app.groups().len()
        );
    }

    #[test]
    fn review_late_search_must_not_enter_new_library() {
        let b = server(GUID_B);
        let mut app = signed_in_app(&[&b]);
        let old = search(&mut app, 1, "gone");
        let tag = target_tag(&app, &old, &b);
        app.clear_results();
        let _ = app
            .begin_read(
                2,
                LinkedReadKind::Library,
                "",
                vec![],
                &BTreeMap::new(),
                DEFAULT_READ_TTL_TICKS,
                None,
            )
            .unwrap();
        let response = accept(
            &mut app,
            1,
            &tag,
            vec![item("old", Some("Movie"), None, "gone")],
        );
        assert!(
            response.is_err() && app.groups().is_empty(),
            "old search response accepted={}, visible groups={}",
            response.is_ok(),
            app.groups().len()
        );
    }

    #[test]
    fn review_unlink_rejects_pending_reply_control() {
        let b = server(GUID_B);
        let mut app = signed_in_app(&[&b]);
        let old = search(&mut app, 1, "gone");
        let tag = target_tag(&app, &old, &b);
        app.unlink(&b).unwrap();
        assert!(
            accept(
                &mut app,
                1,
                &tag,
                vec![item("old", Some("Movie"), None, "gone")]
            )
            .is_err()
        );
        assert!(app.groups().is_empty());
    }

    fn sync_item(server: &ServerKey, id: &str) -> ScopedItemId {
        ScopedItemId::new(server.clone(), id).expect("scoped item")
    }

    fn applied(server: &ServerKey, kind: UserDataKind) -> MutationOutcome {
        MutationOutcome::Applied {
            server: server.clone(),
            item: sync_item(server, "item-1"),
            kind,
            state: UserDataSnapshot::new(true, true),
        }
    }

    #[test]
    fn a_watched_mutation_plans_only_the_other_linked_servers() {
        let (a, b, c) = (server(GUID_A), server(GUID_B), server(GUID_C));
        let mut app = signed_in_app(&[&a, &b]);
        app.set_active(&a).expect("active");
        let item = sync_item(&a, "item-1");
        let dispatch = app
            .begin_sync(&SyncSettings::default(), UserDataKind::Watched, &item, true)
            .expect("dispatch");
        assert_eq!(dispatch.origin(), &a);
        assert_eq!(dispatch.item(), &item);
        assert!(dispatch.desired());
        assert_eq!(dispatch.targets().to_vec(), vec![b.clone()]);
        assert!(!dispatch.targets().contains(&a), "origin is excluded");
        assert!(
            !dispatch.targets().contains(&c),
            "an unlinked server is never a target"
        );
        assert_eq!(dispatch.scope().planned(), 1);
        assert_eq!(dispatch.scope().completed(), 0);
        assert_eq!(
            dispatch.summary().planned,
            2,
            "the plan still shows the origin row"
        );
    }

    #[test]
    fn a_favorite_toggle_respects_its_own_switch() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        app.set_active(&a).expect("active");
        let item = sync_item(&a, "item-1");
        let mut settings = SyncSettings::default();
        settings.set_watched(false);
        settings.set_favorites(true);

        let watched = app
            .begin_sync(&settings, UserDataKind::Watched, &item, true)
            .expect("watched");
        assert!(watched.targets().is_empty(), "watched switch is off");
        let favorite = app
            .begin_sync(&settings, UserDataKind::Favorite, &item, true)
            .expect("favorite");
        assert_eq!(favorite.targets().to_vec(), vec![b.clone()]);

        // Mirror: favorites off, watched on.
        settings.set_watched(true);
        settings.set_favorites(false);
        let watched = app
            .begin_sync(&settings, UserDataKind::Watched, &item, true)
            .expect("watched");
        assert_eq!(watched.targets().to_vec(), vec![b]);
        let favorite = app
            .begin_sync(&settings, UserDataKind::Favorite, &item, true)
            .expect("favorite");
        assert!(favorite.targets().is_empty(), "favorite switch is off");
    }

    #[test]
    fn an_unlinked_server_is_never_targeted_and_cannot_record() {
        let (a, b, c) = (server(GUID_A), server(GUID_B), server(GUID_C));
        let mut app = signed_in_app(&[&a, &b]);
        app.set_active(&a).expect("active");
        let item = sync_item(&a, "item-1");
        let mut dispatch = app
            .begin_sync(&SyncSettings::default(), UserDataKind::Watched, &item, true)
            .expect("dispatch");
        assert!(dispatch.plan().entry(&c).is_none());
        assert_eq!(
            dispatch.record(&applied(&c, UserDataKind::Watched)),
            None,
            "a server outside the linked plan is refused"
        );

        app.unlink(&b).expect("unlink");
        let dispatch = app
            .begin_sync(&SyncSettings::default(), UserDataKind::Watched, &item, true)
            .expect("dispatch");
        assert!(dispatch.targets().is_empty());
        assert_eq!(dispatch.scope().planned(), 0);
    }

    #[test]
    fn recorded_outcomes_fold_into_the_dispatch() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        app.set_active(&a).expect("active");
        let item = sync_item(&a, "item-1");
        let mut dispatch = app
            .begin_sync(&SyncSettings::default(), UserDataKind::Watched, &item, true)
            .expect("dispatch");
        assert!(!dispatch.is_finished());

        let ok = applied(&b, UserDataKind::Watched);
        assert_eq!(dispatch.record(&ok), Some(ServerSyncStatus::Ok));
        assert_eq!(dispatch.scope().completed(), 1);
        assert_eq!(dispatch.scope().planned(), 0);
        assert!(dispatch.is_finished());
        assert_eq!(dispatch.record(&ok), None, "a second result is refused");

        let failed = MutationOutcome::Failed {
            server: b.clone(),
            item: sync_item(&b, "item-1"),
            kind: UserDataKind::Watched,
            failure: MutationFailure::Unreachable,
        };
        assert_eq!(dispatch.record(&failed), None, "the row is already final");
        assert_eq!(
            dispatch.record(&applied(&b, UserDataKind::Favorite)),
            None,
            "the other switch is a different plan"
        );
    }

    fn merged_two_server_group(app: &mut LinkedApp, a: &ServerKey, b: &ServerKey) -> MergedGroup {
        let dispatch = search(app, 1, "movie");
        let tag_a = target_tag(app, &dispatch, a);
        let tag_b = target_tag(app, &dispatch, b);
        accept(
            app,
            1,
            &tag_a,
            vec![item("a-1", Some("Movie"), Some("603"), "A")],
        )
        .expect("page a");
        accept(
            app,
            1,
            &tag_b,
            vec![item("b-1", Some("Movie"), Some("603"), "B")],
        )
        .expect("page b");
        let group = app.groups().first().cloned().expect("merged group");
        assert_eq!(group.copies().len(), 2);
        group
    }

    fn explicit_watched() -> SyncSettings {
        let mut settings = SyncSettings::default();
        settings.set_watched(true);
        settings
    }

    #[test]
    fn production_sync_planning_stays_disabled() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let group = merged_two_server_group(&mut app, &a, &b);
        let source = ScopedItemId::new(a.clone(), "a-1").expect("source");
        let dispatch = app
            .begin_sync_write(
                1,
                &explicit_watched(),
                UserDataKind::Watched,
                &group,
                &source,
                true,
                true,
            )
            .expect("plan");
        assert!(!dispatch.gate_enabled());
        assert!(!dispatch.has_writes());
        assert!(dispatch.requests().is_empty());
        assert!(
            dispatch
                .skipped()
                .contains(&(b.clone(), SyncSkipReason::ProductionGateDisabled))
        );
        assert!(
            dispatch
                .notice()
                .is_some_and(|notice| notice.contains("only to the active server"))
        );
    }

    #[test]
    fn a_gated_sync_uses_the_equivalent_target_item_and_guards_results() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let group = merged_two_server_group(&mut app, &a, &b);
        let source = ScopedItemId::new(a.clone(), "a-1").expect("source");
        let mut dispatch = app
            .begin_sync_write_with_gate(
                7,
                &explicit_watched(),
                UserDataKind::Watched,
                &group,
                &source,
                true,
                true,
                true,
            )
            .expect("plan");
        assert!(dispatch.gate_enabled());
        assert!(dispatch.opted_in());
        assert_eq!(dispatch.target_count(), 1);
        let requests = dispatch.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].server(), &b);
        assert_eq!(requests[0].target_item_id(), "b-1");
        assert_eq!(requests[0].origin_item_id(), "a-1");
        assert_ne!(requests[0].target_item_id(), requests[0].origin_item_id());
        assert_eq!(requests[0].saved_scope(), "default");
        let generation = requests[0].generation();
        let profile = dispatch.profile().clone();

        // A stale request, profile or generation is refused before storing.
        assert_eq!(
            dispatch.record_result(8, &profile, &b, generation, SyncTargetResult::Applied, 1),
            LinkedSyncRecord::StaleRequest
        );
        let other = ProfileKey::parse("kids").expect("profile");
        assert_eq!(
            dispatch.record_result(7, &other, &b, generation, SyncTargetResult::Applied, 1),
            LinkedSyncRecord::StaleProfile
        );
        assert_eq!(
            dispatch.record_result(
                7,
                &profile,
                &b,
                generation + 1,
                SyncTargetResult::Applied,
                1
            ),
            LinkedSyncRecord::StaleGeneration
        );
        let recorded =
            dispatch.record_result(7, &profile, &b, generation, SyncTargetResult::Applied, 1);
        assert!(matches!(recorded, LinkedSyncRecord::Accepted { .. }));
        assert!(dispatch.is_finished());
        assert_eq!(
            dispatch.record_result(7, &profile, &b, generation, SyncTargetResult::Applied, 1),
            LinkedSyncRecord::Duplicate
        );
        assert!(dispatch.summary_line().contains("1 updated"));
    }

    #[test]
    fn a_gated_sync_needs_the_explicit_switch_value() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let group = merged_two_server_group(&mut app, &a, &b);
        let source = ScopedItemId::new(a, "a-1").expect("source");
        // The default is effective-on for display, but not an explicit opt-in.
        let dispatch = app
            .begin_sync_write_with_gate(
                1,
                &SyncSettings::default(),
                UserDataKind::Watched,
                &group,
                &source,
                true,
                true,
                true,
            )
            .expect("plan");
        assert!(!dispatch.opted_in());
        assert!(!dispatch.has_writes());
        assert_eq!(
            dispatch.notice().as_deref(),
            Some("Cross-server sync is off for this profile.")
        );
    }

    #[test]
    fn a_gated_sync_requires_the_origin_write_to_be_confirmed() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut app = signed_in_app(&[&a, &b]);
        let group = merged_two_server_group(&mut app, &a, &b);
        let source = ScopedItemId::new(a, "a-1").expect("source");
        let dispatch = app
            .begin_sync_write_with_gate(
                1,
                &explicit_watched(),
                UserDataKind::Watched,
                &group,
                &source,
                true,
                false,
                true,
            )
            .expect("plan");
        assert!(!dispatch.has_writes());
        assert!(
            dispatch
                .skipped()
                .contains(&(b, SyncSkipReason::OriginNotConfirmed))
        );
    }

    #[test]
    fn the_play_handoff_is_bound_to_the_owning_server() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let app = signed_in_app(&[&a, &b]);
        let item = sync_item(&b, "b-1");
        let request = app.begin_playback(&item, " Movie ", None).expect("handoff");
        assert_eq!(request.server(), &b);
        assert_eq!(request.item_id(), "b-1");
        assert_eq!(request.title(), "Movie");

        // The open library's origin matches only when it is the owner.
        assert!(app.begin_playback(&item, "Movie", Some(&b)).is_ok());
        assert_eq!(
            app.begin_playback(&item, "Movie", Some(&a)),
            Err(LinkedError::CrossedServer {
                expected: b.clone(),
                received: a.clone(),
            })
        );
    }

    #[test]
    fn the_play_handoff_rejects_unlinked_and_unsigned_items() {
        let (a, b, c) = (server(GUID_A), server(GUID_B), server(GUID_C));
        let mut app = signed_in_app(&[&a, &b]);
        let orphan = sync_item(&c, "c-1");
        assert_eq!(
            app.begin_playback(&orphan, "Orphan", None),
            Err(LinkedError::ServerNotLinked { server: c.clone() })
        );

        app.server_expired(&b);
        let item = sync_item(&b, "b-1");
        assert_eq!(
            app.begin_playback(&item, "Movie", None),
            Err(LinkedError::ServerUnsigned { server: b.clone() })
        );

        let offline = sync_item(&a, "a-1");
        app.set_connection(&a, ServerConnection::Offline)
            .expect("set connection");
        assert_eq!(
            app.begin_playback(&offline, "Movie", None),
            Err(LinkedError::ServerNotOnline { server: a })
        );
    }

    #[test]
    fn the_play_handoff_requires_a_saved_address() {
        let a = server(GUID_A);
        let mut app = LinkedApp::new(profile("default"));
        app.sign_in(a.clone(), "Bedroom", None, ServerConnection::Online)
            .expect("sign in");
        let item = sync_item(&a, "a-1");
        assert_eq!(
            app.begin_playback(&item, "Movie", None),
            Err(LinkedError::ServerNoAddress { server: a })
        );
    }
}
