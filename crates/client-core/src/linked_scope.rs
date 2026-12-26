//! Linked-server scope identity, merge, and sync routing (FM-01, FM-02, FM-03, FM-20).
//!
//! Pure: no I/O, clock, network, credentials, or UI. This is the shared model the unified
//! library/search, the Profiles & Servers page, and the per-profile watched/favorite sync
//! switches build on.
//!
//! One invariant runs through every type here:
//!
//! > A value produced in one scope - profile, server, session epoch - is never applied in
//! > another scope, even when the server-side item id is identical.
//!
//! Jellyfin item ids are only unique inside one server. The same GUID can name different
//! media on two servers, and the same media can have different GUIDs on two servers. Raw ids
//! are therefore never a key on their own: [`ScopedItemId`] pairs the server identity with the
//! item id, and [`ScopeTag`] adds the profile and the session epoch that produced a result.
//!
//! Integration points:
//! - `crate::epoch::Epoch` is reused unchanged as the session-generation token.
//! - `crate::servers::{ServerId, ServerEntry, ServerList}` stays the validated saved-server
//!   store; [`ServerKey::from_guid`] is fed `ServerId::as_str()`.
//! - `kattri-settings` profile names feed [`ProfileKey::parse`]; the schema already scopes
//!   several persisted tables by `server_id` and `profile`.
//! - The worker's `WorkerEvent::session_epoch` boundary becomes `ScopeBoundary`, and the
//!   queue/playlist/download stores migrate their raw ids with [`ScopedRecord`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;

use crate::epoch::Epoch;

/// Version of the linked-server record shape. Bumped with a migration when the persisted
/// fields change.
pub const LINKED_SCOPE_VERSION: u32 = 1;
/// Version of a record whose item id is stored as a [`ScopedItemId`]. Stores that keep raw
/// ids migrate to this version through [`ScopedRecord`].
pub const SCOPED_RECORD_VERSION: u32 = 1;
/// Most servers one profile can link. Matches `servers::MAX_SERVERS`.
pub const MAX_LINKED_SERVERS: usize = 32;
/// Longest accepted item id, in characters.
pub const MAX_ITEM_ID_CHARS: usize = 128;
/// Longest accepted provider id, in characters.
pub const MAX_PROVIDER_ID_CHARS: usize = 64;
/// Longest accepted display title, in characters.
pub const MAX_TITLE_CHARS: usize = 256;
/// Longest accepted server display name, in characters. Matches `servers::MAX_DISPLAY_NAME_CHARS`.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;
/// Longest accepted Jellyfin user id, in characters.
pub const MAX_USER_ID_CHARS: usize = 64;
/// Longest accepted base URL, in bytes. Matches `servers::MAX_BASE_URL_BYTES`.
pub const MAX_BASE_URL_BYTES: usize = 2048;
/// Most merged groups one [`MergeIndex`] keeps.
pub const MAX_MERGED_GROUPS: usize = 5_000;
/// Most copies one merged group keeps; further copies are counted, not stored.
pub const MAX_COPIES_PER_GROUP: usize = 8;
/// Most mutations one [`SyncPlan`] and one [`PendingMutations`] keep.
pub const MAX_PENDING_MUTATIONS: usize = 256;
/// Most results one [`SyncReport`] keeps; older results are counted and dropped.
pub const MAX_SYNC_RESULTS: usize = 256;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const FNV_SECOND_SEED: u64 = 0x9e37_79b9_7f4a_7c15;
const MAX_PROFILE_CHARS: usize = 32;
const GUID_GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
const GUID_LEN: usize = 36;

/// Why a scope value was refused. Variants carry no user data, so an error can never echo a
/// URL, token, or item title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeError {
    InvalidServerKey,
    InvalidProfile,
    InvalidItemId,
    InvalidProviderId,
    InvalidDisplayName,
    InvalidUserId,
    InvalidTitle,
    LinkedServerLimit,
    DuplicateServer,
    ServerNotLinked,
    SyncTargetLimit,
}

impl fmt::Display for ScopeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::InvalidServerKey => "Server identity is not a GUID or a usable base URL",
            Self::InvalidProfile => {
                "Profile name must be 1 to 32 lowercase letters, digits, or hyphens"
            }
            Self::InvalidItemId => "Item id is empty, too long, or contains whitespace",
            Self::InvalidProviderId => "Provider id is too long or has unsupported characters",
            Self::InvalidDisplayName => "Server name is empty, too long, or has control characters",
            Self::InvalidUserId => "User id is empty, too long, or has control characters",
            Self::InvalidTitle => "Title is too long or has control characters",
            Self::LinkedServerLimit => "This profile already links the maximum number of servers",
            Self::DuplicateServer => "This server is already linked to the profile",
            Self::ServerNotLinked => "This server is not linked to the profile",
            Self::SyncTargetLimit => "The sync target list is full",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for ScopeError {}

/// Stable identity of one Jellyfin server.
///
/// Normally the server GUID from `/System/Info`, in canonical lowercase 8-4-4-4-12 form.
/// Older servers without a stable GUID use a persisted hash of the normalized base URL
/// instead: the hash is deterministic for a URL, so the scope never changes while the saved
/// address stays the same, and the URL itself is never stored in the scope key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServerKey(String);

impl ServerKey {
    /// A server GUID, in any letter case. Canonicalized to lowercase.
    ///
    /// `crate::servers::ServerId::as_str()` is the integration input, so the GUID rule stays
    /// owned by that module at runtime.
    pub fn from_guid(text: &str) -> Result<Self, ScopeError> {
        canonical_guid(text)
            .map(Self)
            .ok_or(ScopeError::InvalidServerKey)
    }

    /// The persisted fallback for a server with no stable GUID: a 128-bit FNV-1a digest of
    /// the normalized base URL.
    ///
    /// The caller passes the canonical URL from `ServerList` (lowercase scheme and host,
    /// default port removed, no trailing slash). Scheme and authority are lowercased here too,
    /// while the path keeps its case, because two deployments can differ only by path.
    pub fn from_base_url(base_url: &str) -> Result<Self, ScopeError> {
        let text = base_url.trim();
        let (scheme, rest) = text.split_once("://").ok_or(ScopeError::InvalidServerKey)?;
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(ScopeError::InvalidServerKey);
        }
        let (authority, path) = match rest.split_once('/') {
            Some((authority, path)) => (authority, path),
            None => (rest, ""),
        };
        if authority.is_empty() {
            return Err(ScopeError::InvalidServerKey);
        }
        let authority = authority.to_ascii_lowercase();
        let path = path.trim_end_matches('/');
        let normalized = if path.is_empty() {
            format!("{scheme}://{authority}")
        } else {
            format!("{scheme}://{authority}/{path}")
        };
        let usable = normalized.len() <= MAX_BASE_URL_BYTES
            && !normalized
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace());
        if !usable {
            return Err(ScopeError::InvalidServerKey);
        }
        let bytes = normalized.as_bytes();
        let first = fnv1a(FNV_OFFSET, bytes);
        let second = fnv1a(FNV_OFFSET ^ FNV_SECOND_SEED, bytes);
        Ok(Self(format!("url-{first:016x}{second:016x}")))
    }

    /// Parse a server key read from a persisted record.
    ///
    /// Accepts a server GUID in any letter case or the exact `url-` plus 32
    /// hexadecimal digit fallback that [`Self::from_base_url`] writes. A stored
    /// value can therefore never smuggle a URL, token or other server text
    /// back into a scope key.
    pub fn parse_stored(text: &str) -> Result<Self, ScopeError> {
        // Both accepted forms are exactly 36 characters: a GUID or
        // `url-` plus 32 hex digits. Bound the input before any allocation.
        if text.len() != 36 {
            return Err(ScopeError::InvalidServerKey);
        }
        if let Some(guid) = canonical_guid(text) {
            return Ok(Self(guid));
        }
        let lower = text.to_ascii_lowercase();
        let hash = lower
            .strip_prefix("url-")
            .ok_or(ScopeError::InvalidServerKey)?;
        if hash.len() == 32 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            Ok(Self(format!("url-{hash}")))
        } else {
            Err(ScopeError::InvalidServerKey)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this key is the URL-hash fallback rather than a server GUID.
    pub fn is_url_fallback(&self) -> bool {
        self.0.starts_with("url-")
    }
}

impl fmt::Display for ServerKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn canonical_guid(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() != GUID_LEN {
        return None;
    }
    let mut canonical = String::with_capacity(GUID_LEN);
    let mut offset = 0;
    for (index, width) in GUID_GROUPS.iter().enumerate() {
        if index > 0 {
            if bytes.get(offset) != Some(&b'-') {
                return None;
            }
            canonical.push('-');
            offset += 1;
        }
        let group = bytes.get(offset..offset + *width)?;
        if !group.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        canonical.extend(
            group
                .iter()
                .map(|byte| char::from(byte.to_ascii_lowercase())),
        );
        offset += *width;
    }
    Some(canonical)
}

fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    let mut hash = seed;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// One Jetfin profile name, matching the charset rule of
/// `kattri_settings::profile::validate_profile_name`. Reserved names stay that store's job.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProfileKey(String);

impl ProfileKey {
    pub fn parse(text: &str) -> Result<Self, ScopeError> {
        let valid = !text.is_empty()
            && text.chars().count() <= MAX_PROFILE_CHARS
            && text
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if valid {
            Ok(Self(text.to_owned()))
        } else {
            Err(ScopeError::InvalidProfile)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProfileKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A Jellyfin item id together with the server that issued it.
///
/// This is the only item key that may cross a server boundary. Ordering is server first, so
/// equal raw ids from different servers never compare equal.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScopedItemId {
    server: ServerKey,
    item: String,
}

impl ScopedItemId {
    pub fn new(server: ServerKey, item: &str) -> Result<Self, ScopeError> {
        let valid = !item.is_empty()
            && item.chars().count() <= MAX_ITEM_ID_CHARS
            && !item.chars().any(|ch| ch.is_control() || ch.is_whitespace());
        if valid {
            Ok(Self {
                server,
                item: item.to_owned(),
            })
        } else {
            Err(ScopeError::InvalidItemId)
        }
    }

    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn item(&self) -> &str {
        &self.item
    }
}

impl fmt::Display for ScopedItemId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}|{}", self.server, self.item)
    }
}

/// Which external id namespace a provider id belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ProviderKind {
    Tmdb,
    Imdb,
    Tvdb,
}

impl ProviderKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tmdb => "tmdb",
            Self::Imdb => "imdb",
            Self::Tvdb => "tvdb",
        }
    }
}

/// What kind of media a copy is. Provider id namespaces are not shared between
/// movies and TV, so the kind is part of every provider identity.
///
/// `Unknown` is the pre-existing constructor default: it never merges with a typed
/// copy, which is the safe direction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MediaKind {
    #[default]
    Unknown,
    Movie,
    Series,
    Season,
    Episode,
}

/// One normalized provider id, used only for grouping, never for routing.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProviderKey {
    kind: ProviderKind,
    value: String,
}

impl ProviderKey {
    pub fn kind(&self) -> ProviderKind {
        self.kind
    }

    pub fn value(&self) -> &str {
        &self.value
    }
}

/// The provider ids a server returned for one item, already normalized.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderIds {
    tmdb: Option<String>,
    imdb: Option<String>,
    tvdb: Option<String>,
}

impl ProviderIds {
    pub fn new(
        tmdb: Option<&str>,
        imdb: Option<&str>,
        tvdb: Option<&str>,
    ) -> Result<Self, ScopeError> {
        Ok(Self {
            tmdb: normalize_provider(tmdb)?,
            imdb: normalize_provider(imdb)?,
            tvdb: normalize_provider(tvdb)?,
        })
    }

    pub fn get(&self, kind: ProviderKind) -> Option<&str> {
        match kind {
            ProviderKind::Tmdb => self.tmdb.as_deref(),
            ProviderKind::Imdb => self.imdb.as_deref(),
            ProviderKind::Tvdb => self.tvdb.as_deref(),
        }
    }

    /// Every provider id this copy has, in TMDB, IMDb, TVDB order.
    ///
    /// Grouping matches on all of them, not only the first: a copy carrying
    /// `{tmdb, imdb}` is evidence for both namespaces.
    pub fn all(&self) -> Vec<ProviderKey> {
        let mut all = Vec::new();
        for (kind, value) in [
            (ProviderKind::Tmdb, self.tmdb.as_deref()),
            (ProviderKind::Imdb, self.imdb.as_deref()),
            (ProviderKind::Tvdb, self.tvdb.as_deref()),
        ] {
            if let Some(value) = value {
                all.push(ProviderKey {
                    kind,
                    value: value.to_owned(),
                });
            }
        }
        all
    }

    /// The id used for cross-server grouping: TMDB, then IMDb, then TVDB. `None` means the
    /// item can only be grouped by its scoped id, never by title.
    pub fn best(&self) -> Option<ProviderKey> {
        [
            (ProviderKind::Tmdb, self.tmdb.as_deref()),
            (ProviderKind::Imdb, self.imdb.as_deref()),
            (ProviderKind::Tvdb, self.tvdb.as_deref()),
        ]
        .into_iter()
        .find_map(|(kind, value)| {
            value.map(|value| ProviderKey {
                kind,
                value: value.to_owned(),
            })
        })
    }
}

fn normalize_provider(value: Option<&str>) -> Result<Option<String>, ScopeError> {
    let Some(text) = value.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    let valid = text.chars().count() <= MAX_PROVIDER_ID_CHARS
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    if !valid {
        return Err(ScopeError::InvalidProviderId);
    }
    // An all-zero id is a sentinel for "missing", not an identity: every item
    // without metadata would otherwise merge into one card.
    if text.bytes().all(|byte| byte == b'0') {
        return Ok(None);
    }
    Ok(Some(text.to_ascii_lowercase()))
}

/// Identity of one asynchronous result: which profile, which server, which session epoch.
///
/// Every field must match before a result may touch state. Epoch alone is not enough: an
/// epoch counter is run-local and a profile switch can leave the same server active.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ScopeTag {
    profile: ProfileKey,
    server: ServerKey,
    epoch: Epoch,
}

impl ScopeTag {
    pub const fn new(profile: ProfileKey, server: ServerKey, epoch: Epoch) -> Self {
        Self {
            profile,
            server,
            epoch,
        }
    }

    pub fn profile(&self) -> &ProfileKey {
        &self.profile
    }

    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub const fn epoch(&self) -> Epoch {
        self.epoch
    }
}

/// A value tagged with the scope that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scoped<T> {
    tag: ScopeTag,
    value: T,
}

impl<T> Scoped<T> {
    pub const fn new(tag: ScopeTag, value: T) -> Self {
        Self { tag, value }
    }

    pub fn tag(&self) -> &ScopeTag {
        &self.tag
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    pub fn into_value(self) -> T {
        self.value
    }
}

/// Why a tagged value was refused by a [`ScopeBoundary`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScopeRejection {
    /// No profile is signed in.
    SignedOut,
    Profile {
        issued: ProfileKey,
        current: Option<ProfileKey>,
    },
    /// No live session exists for the tag's server (signed out, expired, or unlinked).
    Server { issued: ServerKey },
    Epoch {
        server: ServerKey,
        issued: Epoch,
        current: Epoch,
    },
}

impl fmt::Display for ScopeRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SignedOut => formatter.write_str("no signed-in scope"),
            Self::Profile { .. } => formatter.write_str("result belongs to another profile"),
            Self::Server { .. } => {
                formatter.write_str("result belongs to a server with no session")
            }
            Self::Epoch { .. } => formatter.write_str("result belongs to an older session"),
        }
    }
}

/// The live scopes of the UI: one profile with one session epoch per signed-in server.
///
/// Linking several servers means several sessions at once, so a single global epoch would
/// either invalidate the other servers on every switch (too strict, and the unified library
/// would clear on each switch) or accept a stale result after a re-sign-in (too loose).
/// Instead the epoch counter is monotonic for the whole run and each server holds the epoch
/// of its current session:
///
/// - Signing in to a server assigns it the next epoch. Re-signing in assigns a newer one.
/// - A server's token expiring removes only that server's entry; other servers keep theirs.
/// - Switching the active server changes routing only and keeps every session.
/// - Switching profile or signing out clears every entry. The counter is never reset, so a
///   delayed result from the previous session can never match a later sign-in, even to the
///   same profile and server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeBoundary {
    next_epoch: Epoch,
    profile: Option<ProfileKey>,
    servers: BTreeMap<ServerKey, Epoch>,
    active: Option<ServerKey>,
}

impl Default for ScopeBoundary {
    fn default() -> Self {
        Self::new()
    }
}

impl ScopeBoundary {
    pub fn new() -> Self {
        Self {
            next_epoch: Epoch::NONE,
            profile: None,
            servers: BTreeMap::new(),
            active: None,
        }
    }

    pub fn profile(&self) -> Option<&ProfileKey> {
        self.profile.as_ref()
    }

    pub fn active(&self) -> Option<&ServerKey> {
        self.active.as_ref()
    }

    pub fn is_signed_in(&self) -> bool {
        self.profile.is_some() && !self.servers.is_empty()
    }

    pub fn has_session(&self, server: &ServerKey) -> bool {
        self.servers.contains_key(server)
    }

    pub fn live_servers(&self) -> Vec<&ServerKey> {
        self.servers.keys().collect()
    }

    pub fn epoch_for(&self, server: &ServerKey) -> Option<Epoch> {
        self.servers.get(server).copied()
    }

    /// The tag work for `server` must carry, or `None` when that server has no session.
    pub fn tag_for(&self, server: &ServerKey) -> Option<ScopeTag> {
        Some(ScopeTag {
            profile: self.profile.clone()?,
            server: server.clone(),
            epoch: self.servers.get(server).copied()?,
        })
    }

    /// The tag for the active server, or `None` when no server is active.
    pub fn tag(&self) -> Option<ScopeTag> {
        self.active.as_ref().and_then(|server| self.tag_for(server))
    }

    /// A sign-in result opened a session for this profile and server.
    ///
    /// Signing in to a different profile first drops every old session. Signing in to a
    /// second server of the same profile keeps the first session alive.
    pub fn signed_in(&mut self, profile: ProfileKey, server: ServerKey) -> Epoch {
        if self.profile.as_ref() != Some(&profile) {
            self.profile = Some(profile);
            self.servers.clear();
        }
        let epoch = self.next_epoch.next();
        self.next_epoch = epoch;
        self.servers.insert(server.clone(), epoch);
        self.active = Some(server);
        epoch
    }

    /// The user switched profile. Every session of the previous profile is dropped.
    /// Returns whether the profile changed.
    pub fn switch_profile(&mut self, profile: ProfileKey) -> bool {
        if self.profile.as_ref() == Some(&profile) {
            return false;
        }
        self.profile = Some(profile);
        self.servers.clear();
        self.active = None;
        true
    }

    /// Route new work to another already signed-in server. This is not a session change:
    /// every server keeps its epoch, so delayed results for the others stay valid.
    pub fn switch_server(&mut self, server: ServerKey) -> Option<Epoch> {
        let epoch = self.servers.get(&server).copied()?;
        self.active = Some(server);
        Some(epoch)
    }

    /// One server's session ended (token expired or explicit sign-out for that server).
    /// Other servers keep their sessions.
    pub fn server_signed_out(&mut self, server: &ServerKey) -> Option<Epoch> {
        let removed = self.servers.remove(server);
        if self.active.as_ref() == Some(server) {
            self.active = self.servers.keys().next().cloned();
        }
        removed
    }

    /// The user signed out of the profile. Every session is dropped.
    pub fn sign_out(&mut self) {
        self.profile = None;
        self.servers.clear();
        self.active = None;
    }

    /// Check every component of a tag, in a fixed order, so the reason is deterministic.
    pub fn check(&self, tag: &ScopeTag) -> Result<(), ScopeRejection> {
        let Some(current_profile) = self.profile.as_ref() else {
            return Err(ScopeRejection::SignedOut);
        };
        if current_profile != tag.profile() {
            return Err(ScopeRejection::Profile {
                issued: tag.profile().clone(),
                current: Some(current_profile.clone()),
            });
        }
        let Some(current_epoch) = self.servers.get(tag.server()).copied() else {
            return Err(ScopeRejection::Server {
                issued: tag.server().clone(),
            });
        };
        if current_epoch != tag.epoch() {
            return Err(ScopeRejection::Epoch {
                server: tag.server().clone(),
                issued: tag.epoch(),
                current: current_epoch,
            });
        }
        Ok(())
    }

    pub fn accepts(&self, tag: &ScopeTag) -> bool {
        self.check(tag).is_ok()
    }

    /// Consume a tagged value only when its whole scope is still live.
    pub fn accept<T>(&self, scoped: Scoped<T>) -> Option<T> {
        self.accepts(scoped.tag()).then_some(scoped.value)
    }
}

/// Per-server connection state shown as a row badge or retry chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ServerConnection {
    /// Not checked yet. Treated as unreachable for mutations.
    #[default]
    Unknown,
    Online,
    /// Unreachable now; the cached rows stay visible with an offline badge.
    Offline,
    /// The token was refused; only this server asks for a sign-in.
    SignInRequired,
}

impl ServerConnection {
    pub const fn can_mutate(self) -> bool {
        matches!(self, Self::Online)
    }

    pub const fn retryable(self) -> bool {
        matches!(self, Self::Offline | Self::Unknown)
    }
}

/// One server linked to a profile.
///
/// Holds identifiers and display state only: no URL, token, or password. The base URL stays
/// in `servers.json` through `ServerEntry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedServer {
    server: ServerKey,
    display_name: String,
    profile_user_id: Option<String>,
    connection: ServerConnection,
}

impl LinkedServer {
    pub fn new(
        server: ServerKey,
        display_name: &str,
        profile_user_id: Option<&str>,
    ) -> Result<Self, ScopeError> {
        let name = display_name.trim();
        if name.is_empty()
            || name.chars().count() > MAX_DISPLAY_NAME_CHARS
            || name.chars().any(char::is_control)
        {
            return Err(ScopeError::InvalidDisplayName);
        }
        let user = match profile_user_id.map(str::trim).filter(|id| !id.is_empty()) {
            Some(id) => {
                if id.chars().count() > MAX_USER_ID_CHARS || id.chars().any(char::is_control) {
                    return Err(ScopeError::InvalidUserId);
                }
                Some(id.to_owned())
            }
            None => None,
        };
        Ok(Self {
            server,
            display_name: name.to_owned(),
            profile_user_id: user,
            connection: ServerConnection::Unknown,
        })
    }

    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn profile_user_id(&self) -> Option<&str> {
        self.profile_user_id.as_deref()
    }

    pub fn connection(&self) -> ServerConnection {
        self.connection
    }

    pub fn set_connection(&mut self, connection: ServerConnection) {
        self.connection = connection;
    }
}

/// The servers one profile has linked, with one active server.
///
/// Links are per profile: switching profile loads another list, so one profile's link cannot
/// make another profile's rows appear. Removing the active server falls back to the first
/// remaining one, mirroring `ServerList`'s default rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedServers {
    profile: ProfileKey,
    entries: Vec<LinkedServer>,
    active: Option<ServerKey>,
}

impl LinkedServers {
    pub fn new(profile: ProfileKey) -> Self {
        Self {
            profile,
            entries: Vec::new(),
            active: None,
        }
    }

    pub fn profile(&self) -> &ProfileKey {
        &self.profile
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[LinkedServer] {
        &self.entries
    }

    pub fn get(&self, server: &ServerKey) -> Option<&LinkedServer> {
        self.entries.iter().find(|entry| entry.server == *server)
    }

    pub fn is_linked(&self, server: &ServerKey) -> bool {
        self.get(server).is_some()
    }

    pub fn active(&self) -> Option<&ServerKey> {
        self.active.as_ref()
    }

    pub fn active_entry(&self) -> Option<&LinkedServer> {
        self.active.as_ref().and_then(|server| self.get(server))
    }

    /// Link one server. The first linked server becomes active.
    pub fn link(&mut self, entry: LinkedServer) -> Result<(), ScopeError> {
        if self.entries.len() >= MAX_LINKED_SERVERS {
            return Err(ScopeError::LinkedServerLimit);
        }
        if self.is_linked(entry.server()) {
            return Err(ScopeError::DuplicateServer);
        }
        if self.active.is_none() {
            self.active = Some(entry.server.clone());
        }
        self.entries.push(entry);
        Ok(())
    }

    /// Unlink one server and return it. If it was active, the first remaining server
    /// becomes active.
    pub fn unlink(&mut self, server: &ServerKey) -> Result<LinkedServer, ScopeError> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.server == *server)
            .ok_or(ScopeError::ServerNotLinked)?;
        let removed = self.entries.remove(index);
        if self.active.as_ref() == Some(server) {
            self.active = self.entries.first().map(|entry| entry.server.clone());
        }
        Ok(removed)
    }

    pub fn set_active(&mut self, server: &ServerKey) -> Result<(), ScopeError> {
        if !self.is_linked(server) {
            return Err(ScopeError::ServerNotLinked);
        }
        self.active = Some(server.clone());
        Ok(())
    }

    pub fn set_connection(
        &mut self,
        server: &ServerKey,
        connection: ServerConnection,
    ) -> Result<(), ScopeError> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.server == *server)
            .ok_or(ScopeError::ServerNotLinked)?;
        entry.connection = connection;
        Ok(())
    }

    /// Servers currently reachable, in link order.
    pub fn online_servers(&self) -> Vec<&ServerKey> {
        self.entries
            .iter()
            .filter(|entry| entry.connection == ServerConnection::Online)
            .map(|entry| &entry.server)
            .collect()
    }

    /// Drop every entry whose server is no longer in `saved_servers`. This is the join step
    /// for the Profiles & Servers page: a saved server removed on the sign-in screen must not
    /// keep a ghost link. Returns the number removed.
    pub fn retain_saved(&mut self, saved: &BTreeSet<ServerKey>) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| saved.contains(&entry.server));
        if self
            .active
            .as_ref()
            .is_some_and(|active| !saved.contains(active))
        {
            self.active = self.entries.first().map(|entry| entry.server.clone());
        }
        before - self.entries.len()
    }
}

/// Per-profile watched/favorite sync switches.
///
/// `None` means the user has not chosen: the switch is on only when more than one server is
/// linked, which is exactly when syncing has anything to do. A stored `Some` always wins and
/// persists across restarts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncSettings {
    watched: Option<bool>,
    favorites: Option<bool>,
}

impl SyncSettings {
    pub const fn new() -> Self {
        Self {
            watched: None,
            favorites: None,
        }
    }

    pub const fn watched(&self) -> Option<bool> {
        self.watched
    }

    pub const fn favorites(&self) -> Option<bool> {
        self.favorites
    }

    pub fn watched_effective(&self, linked_servers: usize) -> bool {
        effective(self.watched, linked_servers)
    }

    pub fn favorites_effective(&self, linked_servers: usize) -> bool {
        effective(self.favorites, linked_servers)
    }

    pub fn set_watched(&mut self, enabled: bool) {
        self.watched = Some(enabled);
    }

    pub fn set_favorites(&mut self, enabled: bool) {
        self.favorites = Some(enabled);
    }

    pub fn clear_watched(&mut self) {
        self.watched = None;
    }

    pub fn clear_favorites(&mut self) {
        self.favorites = None;
    }
}

fn effective(stored: Option<bool>, linked_servers: usize) -> bool {
    stored.unwrap_or(linked_servers > 1)
}

/// Which linked servers a sync action may fan out to.
///
/// The default targets every linked server. Turning `all_linked` off uses the explicit set,
/// so a user can keep one server out of sync without disabling the switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncTargets {
    all_linked: bool,
    servers: BTreeSet<ServerKey>,
}

impl Default for SyncTargets {
    fn default() -> Self {
        Self {
            all_linked: true,
            servers: BTreeSet::new(),
        }
    }
}

impl SyncTargets {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn all_linked(&self) -> bool {
        self.all_linked
    }

    pub fn set_all_linked(&mut self, all_linked: bool) {
        self.all_linked = all_linked;
    }

    pub fn servers(&self) -> &BTreeSet<ServerKey> {
        &self.servers
    }

    pub fn include(&mut self, server: ServerKey) -> Result<(), ScopeError> {
        if self.servers.len() >= MAX_LINKED_SERVERS && !self.servers.contains(&server) {
            return Err(ScopeError::SyncTargetLimit);
        }
        self.servers.insert(server);
        Ok(())
    }

    pub fn exclude(&mut self, server: &ServerKey) -> bool {
        self.servers.remove(server)
    }

    pub fn is_target(&self, server: &ServerKey, links: &LinkedServers) -> bool {
        links.is_linked(server) && (self.all_linked || self.servers.contains(server))
    }
}

/// The complete sync choice stored per profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncPolicy {
    settings: SyncSettings,
    targets: SyncTargets,
}

impl SyncPolicy {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn settings(&self) -> &SyncSettings {
        &self.settings
    }

    pub fn settings_mut(&mut self) -> &mut SyncSettings {
        &mut self.settings
    }

    pub fn targets(&self) -> &SyncTargets {
        &self.targets
    }

    pub fn targets_mut(&mut self) -> &mut SyncTargets {
        &mut self.targets
    }
}

/// The two user-data fields that can be synced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum UserDataKind {
    Watched,
    Favorite,
}

impl UserDataKind {
    pub const fn value(self, snapshot: UserDataSnapshot) -> bool {
        match self {
            Self::Watched => snapshot.played,
            Self::Favorite => snapshot.favorite,
        }
    }

    pub fn with_value(self, snapshot: UserDataSnapshot, value: bool) -> UserDataSnapshot {
        match self {
            Self::Watched => UserDataSnapshot {
                played: value,
                favorite: snapshot.favorite,
            },
            Self::Favorite => UserDataSnapshot {
                played: snapshot.played,
                favorite: value,
            },
        }
    }
}

/// The watched/favorite state one server reported for one item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UserDataSnapshot {
    pub played: bool,
    pub favorite: bool,
}

impl UserDataSnapshot {
    pub const fn new(played: bool, favorite: bool) -> Self {
        Self { played, favorite }
    }
}

/// One server's copy of an item, as returned by that server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaCopy {
    item: ScopedItemId,
    provider_ids: ProviderIds,
    title: String,
    user_data: UserDataSnapshot,
    media: MediaKind,
    /// Session epoch that produced this copy. Set by [`MergeIndex::ingest`] from the
    /// tag; `None` only for a copy that has not entered an index yet.
    epoch: Option<Epoch>,
}

impl MediaCopy {
    pub fn new(
        item: ScopedItemId,
        provider_ids: ProviderIds,
        title: &str,
        user_data: UserDataSnapshot,
    ) -> Result<Self, ScopeError> {
        let title = title.trim();
        if title.chars().count() > MAX_TITLE_CHARS || title.chars().any(char::is_control) {
            return Err(ScopeError::InvalidTitle);
        }
        Ok(Self {
            item,
            provider_ids,
            title: title.to_owned(),
            user_data,
            media: MediaKind::Unknown,
            epoch: None,
        })
    }

    /// Attach the media kind. Provider id namespaces differ between movies and TV,
    /// so a copy without a kind only merges with another untyped copy.
    pub fn with_media(mut self, media: MediaKind) -> Self {
        self.media = media;
        self
    }

    pub fn media(&self) -> MediaKind {
        self.media
    }

    /// Session epoch this copy was ingested under, if any.
    pub fn epoch(&self) -> Option<Epoch> {
        self.epoch
    }

    pub fn item(&self) -> &ScopedItemId {
        &self.item
    }

    pub fn provider_ids(&self) -> &ProviderIds {
        &self.provider_ids
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn user_data(&self) -> UserDataSnapshot {
        self.user_data
    }

    pub fn set_user_data(&mut self, user_data: UserDataSnapshot) {
        self.user_data = user_data;
    }

    fn group_key(&self) -> GroupKey {
        match self.provider_ids.best() {
            Some(provider) => GroupKey::Provider {
                media: self.media,
                provider,
            },
            None => GroupKey::Scoped(self.item.clone()),
        }
    }
}

/// How copies are grouped into one card.
///
/// Provider ids group the same media across servers. A copy without provider ids groups by
/// its scoped id only: titles are never a key, because two different media can share a title
/// and one media can be retitled on one server.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GroupKey {
    Provider {
        media: MediaKind,
        provider: ProviderKey,
    },
    Scoped(ScopedItemId),
}

/// One provider id in its media namespace. Two copies may merge only through an
/// equal alias, and never when they disagree on another shared namespace.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AliasKey {
    media: MediaKind,
    kind: ProviderKind,
    value: String,
}

impl AliasKey {
    fn new(media: MediaKind, kind: ProviderKind, value: &str) -> Self {
        Self {
            media,
            kind,
            value: value.to_owned(),
        }
    }
}

/// One deduplicated card: the copies that represent the same media.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergedGroup {
    key: GroupKey,
    /// Profile whose index built this group. Sync planning refuses a group from
    /// another profile even when the server and item keys are identical.
    profile: ProfileKey,
    copies: Vec<MediaCopy>,
    dropped_copies: usize,
}

impl MergedGroup {
    pub fn key(&self) -> &GroupKey {
        &self.key
    }

    pub fn profile(&self) -> &ProfileKey {
        &self.profile
    }

    pub fn copies(&self) -> &[MediaCopy] {
        &self.copies
    }

    /// Copies beyond [`MAX_COPIES_PER_GROUP`]; counted so the UI can say the card is partial.
    pub fn dropped_copies(&self) -> usize {
        self.dropped_copies
    }

    pub fn primary(&self) -> Option<&MediaCopy> {
        self.copies.first()
    }

    pub fn copy(&self, item: &ScopedItemId) -> Option<&MediaCopy> {
        self.copies.iter().find(|copy| copy.item == *item)
    }

    /// Distinct servers in copy order, for the badge row.
    pub fn servers(&self) -> Vec<&ServerKey> {
        let mut seen = BTreeSet::new();
        let mut servers = Vec::new();
        for copy in &self.copies {
            if seen.insert(copy.item.server()) {
                servers.push(copy.item.server());
            }
        }
        servers
    }
}

/// What happened to one copy offered to a [`MergeIndex`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngestOutcome {
    /// The copy opened a new group at this index.
    NewGroup(usize),
    /// The copy joined an existing group at this index.
    JoinedGroup(usize),
    /// A copy already in the index was refreshed (same scope and item).
    UpdatedCopy(usize),
    /// The group is at its copy bound; the copy was counted but not stored.
    CopyOverflow(usize),
    /// The index is at [`MAX_MERGED_GROUPS`]; the caller must clear or evict.
    GroupLimit,
    /// The copy was refused before touching the index.
    Rejected(IngestRejection),
}

/// Why a copy was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngestRejection {
    /// The tag does not belong to this index's profile and epoch.
    StaleScope,
    /// The tag names a different profile than the linked-server list.
    ProfileMismatch,
    /// The tag's server is not linked to this profile.
    ServerNotLinked,
    /// The tag says server A but the copy is scoped to server B: a crossed response.
    ItemServerMismatch,
    /// The copy's provider ids point at more than one existing group, or disagree
    /// with a group's id of the same kind. Merging would join different media.
    ConflictingProviderIds,
}

/// The merged catalog for one profile.
///
/// The profile is fixed at construction. Switching profile creates a new index (or clears
/// this one through [`Self::retain_profile`]); [`Self::ingest`] additionally checks every tag
/// against the live [`ScopeBoundary`], so a delayed result from an ended session can never
/// add a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeIndex {
    profile: ProfileKey,
    groups: Vec<MergedGroup>,
    by_copy: BTreeMap<ScopedItemId, usize>,
    /// Every provider alias of every stored copy, mapped to its group. Matching all
    /// aliases (instead of only the highest-priority id) is what detects conflicts.
    aliases: BTreeMap<AliasKey, usize>,
    copy_count: usize,
}

impl MergeIndex {
    pub fn new(profile: ProfileKey) -> Self {
        Self {
            profile,
            groups: Vec::new(),
            by_copy: BTreeMap::new(),
            aliases: BTreeMap::new(),
            copy_count: 0,
        }
    }

    pub fn profile(&self) -> &ProfileKey {
        &self.profile
    }

    pub fn groups(&self) -> &[MergedGroup] {
        &self.groups
    }

    pub fn len(&self) -> usize {
        self.groups.len()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }

    pub fn copy_count(&self) -> usize {
        self.copy_count
    }

    pub fn group_for(&self, item: &ScopedItemId) -> Option<&MergedGroup> {
        self.by_copy
            .get(item)
            .and_then(|index| self.groups.get(*index))
    }

    /// Whether this index belongs to the boundary's profile.
    pub fn matches(&self, boundary: &ScopeBoundary) -> bool {
        boundary.profile() == Some(&self.profile)
    }

    /// Add one server response. The tag must pass the live boundary, the server must be
    /// linked, and the copy must be scoped to the tag's server.
    ///
    /// A copy already stored under this scoped id is replaced when its session epoch or
    /// provider identity changed, so a corrected response is re-grouped instead of keeping
    /// the first answer forever.
    pub fn ingest(
        &mut self,
        tag: &ScopeTag,
        boundary: &ScopeBoundary,
        links: &LinkedServers,
        mut copy: MediaCopy,
    ) -> IngestOutcome {
        if boundary.check(tag).is_err() || tag.profile() != &self.profile {
            return IngestOutcome::Rejected(IngestRejection::StaleScope);
        }
        if links.profile() != &self.profile {
            return IngestOutcome::Rejected(IngestRejection::ProfileMismatch);
        }
        if !links.is_linked(tag.server()) {
            return IngestOutcome::Rejected(IngestRejection::ServerNotLinked);
        }
        if copy.item.server() != tag.server() {
            return IngestOutcome::Rejected(IngestRejection::ItemServerMismatch);
        }
        copy.epoch = Some(tag.epoch());

        if let Some(group_index) = self.by_copy.get(&copy.item).copied() {
            let unchanged = self
                .groups
                .get(group_index)
                .and_then(|group| {
                    group
                        .copies
                        .iter()
                        .find(|existing| existing.item == copy.item)
                })
                .is_some_and(|existing| {
                    existing.epoch == copy.epoch
                        && existing.media == copy.media
                        && existing.provider_ids == copy.provider_ids
                });
            if unchanged {
                let Some(group) = self.groups.get_mut(group_index) else {
                    return IngestOutcome::Rejected(IngestRejection::StaleScope);
                };
                let Some(existing) = group
                    .copies
                    .iter_mut()
                    .find(|existing| existing.item == copy.item)
                else {
                    return IngestOutcome::Rejected(IngestRejection::StaleScope);
                };
                existing.user_data = copy.user_data;
                return IngestOutcome::UpdatedCopy(group_index);
            }
            let previous = self.groups.get(group_index).and_then(|group| {
                group
                    .copies
                    .iter()
                    .find(|existing| existing.item == copy.item)
                    .cloned()
            });
            self.remove_copy(&copy.item);
            return match self.place(copy) {
                IngestOutcome::NewGroup(index)
                | IngestOutcome::JoinedGroup(index)
                | IngestOutcome::UpdatedCopy(index) => IngestOutcome::UpdatedCopy(index),
                other => {
                    // A refused re-key must not lose the copy that was already known.
                    if let Some(previous) = previous {
                        let _ = self.place(previous);
                    }
                    other
                }
            };
        }

        self.place(copy)
    }

    fn place(&mut self, copy: MediaCopy) -> IngestOutcome {
        let providers = copy.provider_ids.all();
        if providers.is_empty() {
            // A scoped group contains only this item. Ingest already checked by_copy,
            // and re-keying removes the old copy before placement or rollback.
            debug_assert!(!self.by_copy.contains_key(&copy.item));
            if self.groups.len() >= MAX_MERGED_GROUPS {
                return IngestOutcome::GroupLimit;
            }
            return self.push_group(copy.group_key(), copy);
        }

        let media = copy.media;
        let mut matched = BTreeSet::new();
        for provider in &providers {
            let alias = AliasKey::new(media, provider.kind(), provider.value());
            if let Some(group_index) = self.aliases.get(&alias) {
                matched.insert(*group_index);
            }
        }
        if matched.len() > 1 {
            return IngestOutcome::Rejected(IngestRejection::ConflictingProviderIds);
        }
        if let Some(group_index) = matched.first().copied() {
            if self.conflicts_with_group(group_index, &copy) {
                return IngestOutcome::Rejected(IngestRejection::ConflictingProviderIds);
            }
            return self.join_group(group_index, copy);
        }
        if self.groups.len() >= MAX_MERGED_GROUPS {
            return IngestOutcome::GroupLimit;
        }
        let key = copy.group_key();
        self.push_group(key, copy)
    }

    /// Two copies of the same media kind may not disagree on a provider id of a kind
    /// they both carry: one of the two ids is wrong, so merging could sync the wrong item.
    fn conflicts_with_group(&self, group_index: usize, copy: &MediaCopy) -> bool {
        let Some(group) = self.groups.get(group_index) else {
            return true;
        };
        group.copies.iter().any(|existing| {
            existing.media == copy.media
                && [ProviderKind::Tmdb, ProviderKind::Imdb, ProviderKind::Tvdb]
                    .into_iter()
                    .any(|kind| {
                        match (existing.provider_ids.get(kind), copy.provider_ids.get(kind)) {
                            (Some(left), Some(right)) => left != right,
                            _ => false,
                        }
                    })
        })
    }

    fn join_group(&mut self, group_index: usize, copy: MediaCopy) -> IngestOutcome {
        let item = copy.item.clone();
        let media = copy.media;
        let providers = copy.provider_ids.all();
        let stored = match self.groups.get_mut(group_index) {
            Some(group) if group.copies.len() < MAX_COPIES_PER_GROUP => {
                group.copies.push(copy);
                true
            }
            Some(group) => {
                group.dropped_copies += 1;
                false
            }
            None => false,
        };
        if stored {
            self.by_copy.insert(item, group_index);
            for provider in providers {
                self.aliases.insert(
                    AliasKey::new(media, provider.kind(), provider.value()),
                    group_index,
                );
            }
            self.copy_count += 1;
            IngestOutcome::JoinedGroup(group_index)
        } else {
            IngestOutcome::CopyOverflow(group_index)
        }
    }

    fn push_group(&mut self, key: GroupKey, copy: MediaCopy) -> IngestOutcome {
        let group_index = self.groups.len();
        let item = copy.item.clone();
        let media = copy.media;
        let providers = copy.provider_ids.all();
        self.groups.push(MergedGroup {
            key,
            profile: self.profile.clone(),
            copies: vec![copy],
            dropped_copies: 0,
        });
        self.by_copy.insert(item, group_index);
        for provider in providers {
            self.aliases.insert(
                AliasKey::new(media, provider.kind(), provider.value()),
                group_index,
            );
        }
        self.copy_count += 1;
        IngestOutcome::NewGroup(group_index)
    }

    fn remove_copy(&mut self, item: &ScopedItemId) {
        let Some(group_index) = self.by_copy.get(item).copied() else {
            return;
        };
        let Some(group) = self.groups.get_mut(group_index) else {
            return;
        };
        group.copies.retain(|copy| copy.item != *item);
        if group.copies.is_empty() {
            self.groups.remove(group_index);
        }
        self.rebuild_index();
    }

    /// Drop copies whose server is no longer linked. Cached rows from an offline server are
    /// kept: only an unlink removes data, and a connection failure is not an unlink.
    pub fn retain_linked(&mut self, links: &LinkedServers) -> usize {
        if links.profile() != &self.profile {
            return 0;
        }
        let mut removed = 0;
        for group in &mut self.groups {
            group.copies.retain(|copy| {
                let keep = links.is_linked(copy.item.server());
                if !keep {
                    removed += 1;
                }
                keep
            });
        }
        self.groups.retain(|group| !group.copies.is_empty());
        self.rebuild_index();
        removed
    }

    /// Drop copies whose server session is no longer the boundary's current one
    /// (signed out, or re-signed in with a newer epoch). Returns how many were removed.
    pub fn retain_scope(&mut self, boundary: &ScopeBoundary) -> usize {
        let mut removed = 0;
        for group in &mut self.groups {
            group.copies.retain(|copy| {
                let keep = copy
                    .epoch
                    .is_some_and(|epoch| boundary.epoch_for(copy.item.server()) == Some(epoch));
                if !keep {
                    removed += 1;
                }
                keep
            });
        }
        self.groups.retain(|group| !group.copies.is_empty());
        if removed > 0 {
            self.rebuild_index();
        }
        removed
    }

    pub fn clear(&mut self) {
        self.groups.clear();
        self.by_copy.clear();
        self.aliases.clear();
        self.copy_count = 0;
    }

    /// Clear every cached row when the boundary left this index's profile. Returns whether
    /// anything was cleared. Rows from an offline or signed-out server stay: they belong to
    /// the same profile and server, and are shown read-only until the server returns.
    pub fn retain_profile(&mut self, boundary: &ScopeBoundary) -> bool {
        if boundary.profile() == Some(&self.profile) {
            return false;
        }
        self.clear();
        true
    }

    fn rebuild_index(&mut self) {
        self.by_copy.clear();
        self.aliases.clear();
        self.copy_count = 0;
        for (index, group) in self.groups.iter().enumerate() {
            for copy in &group.copies {
                self.by_copy.insert(copy.item.clone(), index);
                for provider in copy.provider_ids.all() {
                    self.aliases.insert(
                        AliasKey::new(copy.media, provider.kind(), provider.value()),
                        index,
                    );
                }
                self.copy_count += 1;
            }
        }
    }
}

/// A user action on one watched/favorite value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserDataIntent {
    kind: UserDataKind,
    source: ScopedItemId,
    desired: bool,
}

impl UserDataIntent {
    pub fn new(kind: UserDataKind, source: ScopedItemId, desired: bool) -> Self {
        Self {
            kind,
            source,
            desired,
        }
    }

    pub fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub fn source(&self) -> &ScopedItemId {
        &self.source
    }

    pub fn desired(&self) -> bool {
        self.desired
    }
}

/// Why one server was left out of a sync plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The watched/favorite switch is off; only the source server is touched.
    SyncDisabled,
    /// The server is linked but not in the user's sync target set.
    NotTargeted,
    /// The server is no longer linked.
    NotLinked,
    /// The server is offline and the user did not opt into deferred work.
    Offline,
    /// Connection state is unknown, which is not proof of reachability.
    ConnectionUnknown,
    /// This server needs a new sign-in; a queued mutation cannot fix that.
    SignInRequired,
    /// The server already has the requested value.
    AlreadyInState,
    /// The same server and item were planned twice.
    Duplicate,
    /// The copy came from an ended session: the server is signed out or re-signed in.
    StaleSession,
    /// The plan reached [`MAX_PENDING_MUTATIONS`].
    PlanLimit,
}

/// One server left out of a plan, with the reason to show as a chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedTarget {
    server: ServerKey,
    item: ScopedItemId,
    kind: UserDataKind,
    reason: SkipReason,
}

impl SkippedTarget {
    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn item(&self) -> &ScopedItemId {
        &self.item
    }

    pub fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub fn reason(&self) -> SkipReason {
        self.reason
    }
}

/// Why no plan was produced at all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncRejection {
    SignedOut,
    ProfileMismatch,
    SourceNotInGroup,
    SourceServerMismatch,
    /// The source copy was ingested under an older session epoch.
    StaleSource,
}

/// One mutation to send to one server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedMutation {
    /// The originating scope: profile, source server, and source session epoch.
    tag: ScopeTag,
    /// The scope that receives this write: profile, target server, and the target
    /// session epoch the expected snapshot came from.
    target: ScopeTag,
    server: ServerKey,
    item: ScopedItemId,
    kind: UserDataKind,
    desired: bool,
    expected: UserDataSnapshot,
    deferred: bool,
}

impl PlannedMutation {
    pub fn tag(&self) -> &ScopeTag {
        &self.tag
    }

    pub fn target(&self) -> &ScopeTag {
        &self.target
    }

    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn item(&self) -> &ScopedItemId {
        &self.item
    }

    pub fn kind(&self) -> UserDataKind {
        self.kind
    }

    pub fn desired(&self) -> bool {
        self.desired
    }

    /// The state the user saw. A server whose state differs is never overwritten.
    pub fn expected(&self) -> UserDataSnapshot {
        self.expected
    }

    /// True when the server was unreachable and the user opted into retrying later.
    pub fn deferred(&self) -> bool {
        self.deferred
    }
}

/// The per-server work for one user action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncPlan {
    tag: Option<ScopeTag>,
    mutations: Vec<PlannedMutation>,
    skipped: Vec<SkippedTarget>,
    rejection: Option<SyncRejection>,
}

impl SyncPlan {
    /// The originating scope, absent when the plan was rejected outright.
    pub fn tag(&self) -> Option<&ScopeTag> {
        self.tag.as_ref()
    }

    pub fn mutations(&self) -> &[PlannedMutation] {
        &self.mutations
    }

    pub fn skipped(&self) -> &[SkippedTarget] {
        &self.skipped
    }

    pub fn rejection(&self) -> Option<&SyncRejection> {
        self.rejection.as_ref()
    }

    pub fn is_empty(&self) -> bool {
        self.mutations.is_empty()
    }

    fn rejected(rejection: SyncRejection) -> Self {
        Self {
            tag: None,
            mutations: Vec::new(),
            skipped: Vec::new(),
            rejection: Some(rejection),
        }
    }
}

/// Plan the watched/favorite fan-out for one merged card.
///
/// Rules:
/// - The action originates on the active server; a source copy from another server is
///   refused rather than routed across scopes.
/// - With the switch off, only the source server is touched.
/// - With it on, every copy on a linked, targeted server is touched, each with its own
///   expected snapshot, so a newer state on server B is never silently overwritten.
/// - Offline and unknown servers are skipped unless `include_unreachable`; a sign-in-required
///   server is always skipped because a queued mutation has no token.
pub fn plan_user_data_sync(
    boundary: &ScopeBoundary,
    links: &LinkedServers,
    policy: &SyncPolicy,
    group: &MergedGroup,
    intent: &UserDataIntent,
    include_unreachable: bool,
) -> SyncPlan {
    let Some(tag) = boundary.tag() else {
        return SyncPlan::rejected(SyncRejection::SignedOut);
    };
    if tag.profile() != links.profile() || group.profile() != tag.profile() {
        return SyncPlan::rejected(SyncRejection::ProfileMismatch);
    }
    let Some(source_copy) = group.copy(intent.source()) else {
        return SyncPlan::rejected(SyncRejection::SourceNotInGroup);
    };
    if source_copy.item().server() != tag.server() {
        return SyncPlan::rejected(SyncRejection::SourceServerMismatch);
    }
    if source_copy.epoch() != Some(tag.epoch()) {
        return SyncPlan::rejected(SyncRejection::StaleSource);
    }

    let sync_enabled = match intent.kind() {
        UserDataKind::Watched => policy.settings().watched_effective(links.len()),
        UserDataKind::Favorite => policy.settings().favorites_effective(links.len()),
    };

    let mut mutations: Vec<PlannedMutation> = Vec::new();
    let mut skipped: Vec<SkippedTarget> = Vec::new();
    for copy in group.copies() {
        let server = copy.item().server().clone();
        let is_source = copy.item() == intent.source();
        if !is_source && !sync_enabled {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::SyncDisabled,
            ));
            continue;
        }
        if !is_source && !policy.targets().is_target(&server, links) {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::NotTargeted,
            ));
            continue;
        }
        let Some(link) = links.get(&server) else {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::NotLinked,
            ));
            continue;
        };
        // A linked server can still have no live session, or a newer one: the
        // copy's snapshot then belongs to an ended scope and must not be written.
        let Some(copy_epoch) = copy.epoch() else {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::StaleSession,
            ));
            continue;
        };
        if boundary.epoch_for(&server) != Some(copy_epoch) {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::StaleSession,
            ));
            continue;
        }
        let deferred = match link.connection() {
            ServerConnection::Online => false,
            ServerConnection::Offline => {
                if !include_unreachable {
                    skipped.push(skipped_target(
                        &server,
                        copy,
                        intent.kind(),
                        SkipReason::Offline,
                    ));
                    continue;
                }
                true
            }
            ServerConnection::Unknown => {
                if !include_unreachable {
                    skipped.push(skipped_target(
                        &server,
                        copy,
                        intent.kind(),
                        SkipReason::ConnectionUnknown,
                    ));
                    continue;
                }
                true
            }
            ServerConnection::SignInRequired => {
                skipped.push(skipped_target(
                    &server,
                    copy,
                    intent.kind(),
                    SkipReason::SignInRequired,
                ));
                continue;
            }
        };
        if intent.kind().value(copy.user_data()) == intent.desired() {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::AlreadyInState,
            ));
            continue;
        }
        if mutations
            .iter()
            .any(|planned| planned.item == copy.item && planned.kind == intent.kind())
        {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::Duplicate,
            ));
            continue;
        }
        if mutations.len() >= MAX_PENDING_MUTATIONS {
            skipped.push(skipped_target(
                &server,
                copy,
                intent.kind(),
                SkipReason::PlanLimit,
            ));
            continue;
        }
        mutations.push(PlannedMutation {
            tag: tag.clone(),
            target: ScopeTag::new(tag.profile().clone(), server.clone(), copy_epoch),
            server,
            item: copy.item().clone(),
            kind: intent.kind(),
            desired: intent.desired(),
            expected: copy.user_data(),
            deferred,
        });
    }

    SyncPlan {
        tag: Some(tag),
        mutations,
        skipped,
        rejection: None,
    }
}

fn skipped_target(
    server: &ServerKey,
    copy: &MediaCopy,
    kind: UserDataKind,
    reason: SkipReason,
) -> SkippedTarget {
    SkippedTarget {
        server: server.clone(),
        item: copy.item().clone(),
        kind,
        reason,
    }
}

/// What the worker observed when it tried one planned mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutationAttempt {
    /// The server confirmed the change; `state` is the fresh user data.
    Applied(UserDataSnapshot),
    Unreachable,
    SignInRequired,
    /// The server answered with an error code; no free-form server text is carried.
    Refused(MutationErrorCode),
}

/// A bounded error code for a refused mutation. The UI localizes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MutationErrorCode {
    Unauthorized,
    NotFound,
    Conflict,
    ServerError,
    Other,
}

/// Why one mutation did not apply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutationFailure {
    Unreachable,
    SignInRequired,
    /// The server state changed since the user saw it; nothing was written.
    Conflict {
        server_state: UserDataSnapshot,
    },
    /// The server answered success but the requested value is not there.
    NotApplied {
        server_state: UserDataSnapshot,
    },
    Refused(MutationErrorCode),
}

/// What one server did for one planned mutation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MutationOutcome {
    Applied {
        server: ServerKey,
        item: ScopedItemId,
        kind: UserDataKind,
        state: UserDataSnapshot,
    },
    Failed {
        server: ServerKey,
        item: ScopedItemId,
        kind: UserDataKind,
        failure: MutationFailure,
    },
    Skipped {
        server: ServerKey,
        item: ScopedItemId,
        kind: UserDataKind,
        reason: SkipReason,
    },
}

/// One server's outcome, tagged with the scope that planned it.
///
/// The tag is what keeps a delayed result from a previous session out of the next one's
/// report and ledger, even when the server and item ids are identical.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutationResult {
    tag: ScopeTag,
    /// Scope of the server that was written, when the result came from a planned
    /// mutation. A skipped result has no write and therefore no target.
    target: Option<ScopeTag>,
    outcome: MutationOutcome,
}

impl MutationResult {
    pub fn new(tag: ScopeTag, outcome: MutationOutcome) -> Self {
        Self {
            tag,
            target: None,
            outcome,
        }
    }

    pub fn tag(&self) -> &ScopeTag {
        &self.tag
    }

    pub fn target(&self) -> Option<&ScopeTag> {
        self.target.as_ref()
    }

    pub fn outcome(&self) -> &MutationOutcome {
        &self.outcome
    }

    pub fn server(&self) -> &ServerKey {
        match &self.outcome {
            MutationOutcome::Applied { server, .. }
            | MutationOutcome::Failed { server, .. }
            | MutationOutcome::Skipped { server, .. } => server,
        }
    }

    pub fn item(&self) -> &ScopedItemId {
        match &self.outcome {
            MutationOutcome::Applied { item, .. }
            | MutationOutcome::Failed { item, .. }
            | MutationOutcome::Skipped { item, .. } => item,
        }
    }

    pub fn is_applied(&self) -> bool {
        matches!(self.outcome, MutationOutcome::Applied { .. })
    }

    pub fn is_failed(&self) -> bool {
        matches!(self.outcome, MutationOutcome::Failed { .. })
    }
}

/// Decide one mutation result from what the server held before the write and what the
/// attempt returned.
///
/// Compare-and-set by value, not by clock: if the server's value for this kind no longer
/// matches what the user saw, the write is reported as a conflict and nothing is applied.
/// A successful write on one server is never turned into a failure by another server.
pub fn resolve_mutation(
    planned: &PlannedMutation,
    observed: UserDataSnapshot,
    attempt: MutationAttempt,
) -> MutationResult {
    let tag = planned.tag.clone();
    let target = Some(planned.target.clone());
    let outcome = if planned.kind.value(observed) != planned.kind.value(planned.expected) {
        MutationOutcome::Failed {
            server: planned.server.clone(),
            item: planned.item.clone(),
            kind: planned.kind,
            failure: MutationFailure::Conflict {
                server_state: observed,
            },
        }
    } else {
        match attempt {
            MutationAttempt::Applied(state) => {
                if planned.kind.value(state) != planned.desired {
                    MutationOutcome::Failed {
                        server: planned.server.clone(),
                        item: planned.item.clone(),
                        kind: planned.kind,
                        failure: MutationFailure::NotApplied {
                            server_state: state,
                        },
                    }
                } else {
                    MutationOutcome::Applied {
                        server: planned.server.clone(),
                        item: planned.item.clone(),
                        kind: planned.kind,
                        state,
                    }
                }
            }
            MutationAttempt::Unreachable => MutationOutcome::Failed {
                server: planned.server.clone(),
                item: planned.item.clone(),
                kind: planned.kind,
                failure: MutationFailure::Unreachable,
            },
            MutationAttempt::SignInRequired => MutationOutcome::Failed {
                server: planned.server.clone(),
                item: planned.item.clone(),
                kind: planned.kind,
                failure: MutationFailure::SignInRequired,
            },
            MutationAttempt::Refused(code) => MutationOutcome::Failed {
                server: planned.server.clone(),
                item: planned.item.clone(),
                kind: planned.kind,
                failure: MutationFailure::Refused(code),
            },
        }
    };
    MutationResult {
        tag,
        target,
        outcome,
    }
}

/// One server's aggregate for the result chips.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerChip {
    server: ServerKey,
    applied: usize,
    failed: usize,
    skipped: usize,
}

impl ServerChip {
    pub fn server(&self) -> &ServerKey {
        &self.server
    }

    pub fn applied(&self) -> usize {
        self.applied
    }

    pub fn failed(&self) -> usize {
        self.failed
    }

    pub fn skipped(&self) -> usize {
        self.skipped
    }
}

/// What happened to one offered result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordOutcome {
    Stored,
    /// The result's tag is not this report's scope.
    WrongScope,
    /// The report is full; the result was counted and dropped.
    Overflow,
}

/// Bounded collection of per-server results for one action.
///
/// A report belongs to exactly one originating scope. A result tagged with another scope is
/// refused, so a delayed answer from a previous profile or session can never appear as this
/// action's success.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncReport {
    tag: ScopeTag,
    results: Vec<MutationResult>,
    dropped: usize,
}

impl SyncReport {
    pub fn new(tag: ScopeTag) -> Self {
        Self {
            tag,
            results: Vec::new(),
            dropped: 0,
        }
    }

    pub fn tag(&self) -> &ScopeTag {
        &self.tag
    }

    /// Record one result. The report is bounded; excess results are counted, not stored.
    pub fn record(&mut self, result: MutationResult) -> RecordOutcome {
        if result.tag != self.tag {
            return RecordOutcome::WrongScope;
        }
        if self.results.len() >= MAX_SYNC_RESULTS {
            self.dropped += 1;
            return RecordOutcome::Overflow;
        }
        self.results.push(result);
        RecordOutcome::Stored
    }

    /// Turn every skipped target of a plan into a skipped result, so one report shows both
    /// sent and not-sent servers. Returns how many were stored.
    pub fn record_plan_skips(&mut self, plan: &SyncPlan) -> usize {
        let Some(tag) = plan.tag() else {
            return 0;
        };
        let mut stored = 0;
        for skip in plan.skipped() {
            let result = MutationResult::new(
                tag.clone(),
                MutationOutcome::Skipped {
                    server: skip.server().clone(),
                    item: skip.item().clone(),
                    kind: skip.kind(),
                    reason: skip.reason(),
                },
            );
            if self.record(result) == RecordOutcome::Stored {
                stored += 1;
            }
        }
        stored
    }

    pub fn results(&self) -> &[MutationResult] {
        &self.results
    }

    pub fn dropped(&self) -> usize {
        self.dropped
    }

    pub fn applied(&self) -> impl Iterator<Item = &MutationResult> {
        self.results.iter().filter(|result| result.is_applied())
    }

    pub fn failed(&self) -> impl Iterator<Item = &MutationResult> {
        self.results.iter().filter(|result| result.is_failed())
    }

    /// Per-server chips, sorted by server key.
    pub fn chips(&self) -> Vec<ServerChip> {
        let mut chips: BTreeMap<ServerKey, ServerChip> = BTreeMap::new();
        for result in &self.results {
            let chip = chips
                .entry(result.server().clone())
                .or_insert_with(|| ServerChip {
                    server: result.server().clone(),
                    applied: 0,
                    failed: 0,
                    skipped: 0,
                });
            match result.outcome() {
                MutationOutcome::Applied { .. } => chip.applied += 1,
                MutationOutcome::Failed { .. } => chip.failed += 1,
                MutationOutcome::Skipped { .. } => chip.skipped += 1,
            }
        }
        chips.into_values().collect()
    }

    /// Conflicts that need a user decision, with the server's newer state.
    pub fn conflicts(&self) -> Vec<(&ScopedItemId, UserDataSnapshot)> {
        self.results
            .iter()
            .filter_map(|result| match result.outcome() {
                MutationOutcome::Failed {
                    item,
                    failure: MutationFailure::Conflict { server_state },
                    ..
                } => Some((item, *server_state)),
                _ => None,
            })
            .collect()
    }
}

/// What applying a report changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApplySummary {
    pub applied: usize,
    pub failed: usize,
    pub conflicts: usize,
    pub skipped: usize,
    /// Results whose target server session ended or moved on before they applied.
    pub stale: usize,
}

/// The last confirmed user-data state per scoped item.
///
/// Only applied results update the ledger. A failed server keeps its previous state, so the
/// successful servers are never rolled back because another one failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserDataLedger {
    entries: BTreeMap<ScopedItemId, UserDataSnapshot>,
}

impl UserDataLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn seed(&mut self, copy: &MediaCopy) {
        self.entries.insert(copy.item.clone(), copy.user_data);
    }

    pub fn get(&self, item: &ScopedItemId) -> Option<UserDataSnapshot> {
        self.entries.get(item).copied()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Apply one report, but only while the scope that produced it is still live.
    ///
    /// A stale report is refused whole: no entry changes, so a delayed result from an
    /// earlier profile or session cannot write into the current ledger.
    pub fn apply_report(
        &mut self,
        boundary: &ScopeBoundary,
        report: &SyncReport,
    ) -> Result<ApplySummary, ScopeRejection> {
        boundary.check(report.tag())?;
        let mut summary = ApplySummary::default();
        for result in report.results() {
            // The report tag proves the source scope. Each write also names the
            // target scope, which can end independently (B signs out or back in
            // while A's session stays live).
            if let Some(target) = result.target()
                && boundary.check(target).is_err()
            {
                summary.stale += 1;
                continue;
            }
            match result.outcome() {
                MutationOutcome::Applied { item, state, .. } => {
                    self.entries.insert(item.clone(), *state);
                    summary.applied += 1;
                }
                MutationOutcome::Failed { failure, .. } => {
                    summary.failed += 1;
                    if matches!(
                        failure,
                        MutationFailure::Conflict { .. } | MutationFailure::NotApplied { .. }
                    ) {
                        summary.conflicts += 1;
                    }
                }
                MutationOutcome::Skipped { .. } => summary.skipped += 1,
            }
        }
        Ok(summary)
    }
}

/// What enqueueing did when the queue was full.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Accepted,
    /// The oldest entry was dropped to stay bounded. The UI should surface that.
    ReplacedOldest,
}

/// Bounded queue of mutations waiting for their server.
///
/// Every entry carries the scope that planned it. Taking work for the current scope drops
/// everything else: pending work is never replayed blindly after a profile switch, sign-out,
/// or re-sign-in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingMutations {
    entries: VecDeque<PlannedMutation>,
}

impl PendingMutations {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn enqueue(&mut self, mutation: PlannedMutation) -> EnqueueOutcome {
        let mut outcome = EnqueueOutcome::Accepted;
        if self.entries.len() >= MAX_PENDING_MUTATIONS {
            self.entries.pop_front();
            outcome = EnqueueOutcome::ReplacedOldest;
        }
        self.entries.push_back(mutation);
        outcome
    }

    /// Drain the entries that belong to the live scope; drop every stale entry.
    pub fn take_current(&mut self, boundary: &ScopeBoundary) -> Vec<PlannedMutation> {
        let mut current = Vec::new();
        while let Some(entry) = self.entries.pop_front() {
            if entry_is_current(&entry, boundary) {
                current.push(entry);
            }
        }
        current
    }

    /// Drop stale entries without taking work. Returns how many were removed.
    pub fn purge_stale(&mut self, boundary: &ScopeBoundary) -> usize {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry_is_current(entry, boundary));
        before - self.entries.len()
    }
}

/// Queued work is valid only while both the source and the target scope are live.
fn entry_is_current(entry: &PlannedMutation, boundary: &ScopeBoundary) -> bool {
    boundary.accepts(entry.tag()) && boundary.accepts(entry.target())
}

/// A record from before ids were server-scoped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyRecord<T> {
    raw_item_id: String,
    value: T,
}

impl<T> LegacyRecord<T> {
    pub fn new(raw_item_id: &str, value: T) -> Self {
        Self {
            raw_item_id: raw_item_id.to_owned(),
            value,
        }
    }

    pub fn raw_item_id(&self) -> &str {
        &self.raw_item_id
    }

    pub fn value(&self) -> &T {
        &self.value
    }
}

/// Why a legacy id could not be scoped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MigrationIssue {
    EmptyItemId,
    /// No server session is active, so the record's server is unknown. Kept for a retry
    /// after sign-in instead of being assigned to a guess.
    NoActiveServer,
    InvalidItemId,
}

/// One legacy id's migration result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationOutcome {
    /// The record was already scoped.
    AlreadyScoped(ScopedItemId),
    Migrated {
        from: String,
        to: ScopedItemId,
    },
    /// The raw id and value are preserved for a later retry; nothing was guessed.
    Quarantined {
        raw_item_id: String,
        issue: MigrationIssue,
    },
}

/// Scope one legacy raw item id to the active server.
///
/// Raw ids carry no server, so the only non-guessing rule is "the server the user is signed
/// in to". With no active server the record is quarantined, never assigned to the first
/// linked server.
pub fn migrate_legacy_item_id(
    raw_item_id: &str,
    active_server: Option<&ServerKey>,
) -> MigrationOutcome {
    if raw_item_id.is_empty() {
        return MigrationOutcome::Quarantined {
            raw_item_id: raw_item_id.to_owned(),
            issue: MigrationIssue::EmptyItemId,
        };
    }
    let Some(server) = active_server else {
        return MigrationOutcome::Quarantined {
            raw_item_id: raw_item_id.to_owned(),
            issue: MigrationIssue::NoActiveServer,
        };
    };
    match ScopedItemId::new(server.clone(), raw_item_id) {
        Ok(to) => MigrationOutcome::Migrated {
            from: raw_item_id.to_owned(),
            to,
        },
        Err(_) => MigrationOutcome::Quarantined {
            raw_item_id: raw_item_id.to_owned(),
            issue: MigrationIssue::InvalidItemId,
        },
    }
}

/// A record that stores a scoped item id at [`SCOPED_RECORD_VERSION`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedRecord<T> {
    version: u32,
    item: ScopedItemId,
    value: T,
}

impl<T> ScopedRecord<T> {
    pub fn new(item: ScopedItemId, value: T) -> Self {
        Self {
            version: SCOPED_RECORD_VERSION,
            item,
            value,
        }
    }

    /// Migrate a legacy record. On failure the raw id and the value are preserved for a
    /// retry after sign-in.
    pub fn migrate(
        legacy: LegacyRecord<T>,
        active_server: Option<&ServerKey>,
    ) -> Result<Self, QuarantinedRecord<T>> {
        match migrate_legacy_item_id(legacy.raw_item_id(), active_server) {
            MigrationOutcome::Migrated { to, .. } | MigrationOutcome::AlreadyScoped(to) => {
                Ok(Self::new(to, legacy.value))
            }
            MigrationOutcome::Quarantined { raw_item_id, issue } => Err(QuarantinedRecord {
                raw_item_id,
                issue,
                value: legacy.value,
            }),
        }
    }

    pub const fn version(&self) -> u32 {
        self.version
    }

    pub fn item(&self) -> &ScopedItemId {
        &self.item
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    pub fn into_parts(self) -> (ScopedItemId, T) {
        (self.item, self.value)
    }
}

/// A legacy record kept unchanged because its server is unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuarantinedRecord<T> {
    raw_item_id: String,
    issue: MigrationIssue,
    value: T,
}

impl<T> QuarantinedRecord<T> {
    pub fn raw_item_id(&self) -> &str {
        &self.raw_item_id
    }

    pub fn issue(&self) -> MigrationIssue {
        self.issue
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    pub fn into_legacy(self) -> LegacyRecord<T> {
        LegacyRecord {
            raw_item_id: self.raw_item_id,
            value: self.value,
        }
    }
}
