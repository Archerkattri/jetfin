//! Persisted explicit linked-server choices per profile (FM-01).
//!
//! Pure: this module encodes and decodes the versioned record text only. The
//! caller owns the path, the bounded read, the atomic write and moving a
//! corrupt file aside.
//!
//! The record holds profile names and server identity keys only: no base URL,
//! token, password or user id. A server key is a server GUID or the persisted
//! URL-hash fallback from [`ServerKey::from_base_url`]. Unknown fields written
//! by a newer version are kept verbatim on the next save, so a downgrade does
//! not destroy them; fields whose name looks credential-like are dropped
//! instead of copied.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{Map, Value};

use crate::linked_scope::{MAX_LINKED_SERVERS, ProfileKey, ServerKey};

/// Version written to and required from the persisted record.
pub const LINKED_LINKS_VERSION: u32 = 1;
/// Most profiles one record can hold.
pub const MAX_LINKED_PROFILES: usize = 32;
/// Maximum persisted record size in bytes.
pub const MAX_LINKED_LINKS_BYTES: usize = 64 * 1024;

const VERSION_KEY: &str = "version";
const PROFILES_KEY: &str = "profiles";
const SERVERS_KEY: &str = "servers";

/// Why a linked-server record was refused. Variants carry no user data, so an
/// error can never echo a stored value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkedLinksError {
    /// The text is not the record shape.
    MalformedRecord,
    /// The record was written by a newer, unsupported version.
    UnsupportedVersion,
    /// The text or the encoded result is over [`MAX_LINKED_LINKS_BYTES`].
    RecordTooLarge,
    /// More than [`MAX_LINKED_PROFILES`] profiles.
    ProfileLimit,
    /// More than [`MAX_LINKED_SERVERS`] servers in one profile.
    ServerLimit,
    /// A profile name is not a valid scope profile.
    InvalidProfile,
    /// A server key is not a GUID or the URL-hash fallback.
    InvalidServer,
}

impl fmt::Display for LinkedLinksError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::MalformedRecord => "Linked-server record is malformed",
            Self::UnsupportedVersion => "Linked-server record has an unsupported version",
            Self::RecordTooLarge => "Linked-server record is too large",
            Self::ProfileLimit => "Linked-server record has too many profiles",
            Self::ServerLimit => "A profile links too many servers",
            Self::InvalidProfile => "Linked-server record has an invalid profile name",
            Self::InvalidServer => "Linked-server record has an invalid server key",
        })
    }
}

impl std::error::Error for LinkedLinksError {}

/// The explicit linked-server choices of this device, one set per profile.
///
/// A profile without an entry has no stored choice: the caller decides the
/// default. An entry with an empty list is a choice to link nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkedProfileLinks {
    profiles: BTreeMap<ProfileKey, ProfileLinks>,
    /// Unknown top-level fields from a newer record, kept on save.
    extra: Map<String, Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ProfileLinks {
    servers: Vec<ServerKey>,
    /// Unknown fields of this profile's object, kept on save.
    extra: Map<String, Value>,
}

impl LinkedProfileLinks {
    pub fn new() -> Self {
        Self::default()
    }

    /// The explicit links of one profile, or `None` when it has no stored
    /// choice yet.
    pub fn links_for(&self, profile: &ProfileKey) -> Option<&[ServerKey]> {
        self.profiles
            .get(profile)
            .map(|entry| entry.servers.as_slice())
    }

    /// Profiles with an explicit choice, in name order.
    pub fn profiles(&self) -> impl Iterator<Item = &ProfileKey> + '_ {
        self.profiles.keys()
    }

    /// Move one profile's explicit set to another name. Any entry already
    /// stored under the new name is replaced. Returns whether an entry moved.
    pub fn rename_profile(&mut self, old: &ProfileKey, new: &ProfileKey) -> bool {
        if old == new {
            return false;
        }
        let Some(entry) = self.profiles.remove(old) else {
            return false;
        };
        self.profiles.insert(new.clone(), entry);
        true
    }

    /// Forget one profile's explicit set, so a profile later created with the
    /// same name starts with no choice. Returns whether an entry was removed.
    pub fn remove_profile(&mut self, profile: &ProfileKey) -> bool {
        self.profiles.remove(profile).is_some()
    }

    /// Store the explicit set for one profile. Duplicates are dropped and the
    /// given order is kept. An empty set records "link nothing", not absence.
    pub fn set_links(
        &mut self,
        profile: ProfileKey,
        servers: Vec<ServerKey>,
    ) -> Result<(), LinkedLinksError> {
        let mut unique: Vec<ServerKey> = Vec::new();
        for server in servers {
            if !unique.contains(&server) {
                unique.push(server);
            }
        }
        if unique.len() > MAX_LINKED_SERVERS {
            return Err(LinkedLinksError::ServerLimit);
        }
        if let Some(entry) = self.profiles.get_mut(&profile) {
            entry.servers = unique;
            return Ok(());
        }
        if self.profiles.len() >= MAX_LINKED_PROFILES {
            return Err(LinkedLinksError::ProfileLimit);
        }
        self.profiles.insert(
            profile,
            ProfileLinks {
                servers: unique,
                extra: Map::new(),
            },
        );
        Ok(())
    }

    /// Decode a bounded record. Unknown fields are kept; credential-like field
    /// names are dropped.
    pub fn decode(text: &str) -> Result<Self, LinkedLinksError> {
        if text.len() > MAX_LINKED_LINKS_BYTES {
            return Err(LinkedLinksError::RecordTooLarge);
        }
        let value: Value =
            serde_json::from_str(text).map_err(|_| LinkedLinksError::MalformedRecord)?;
        let Value::Object(mut root) = value else {
            return Err(LinkedLinksError::MalformedRecord);
        };
        let version = root
            .remove(VERSION_KEY)
            .and_then(|value| value.as_u64())
            .ok_or(LinkedLinksError::MalformedRecord)?;
        if version != u64::from(LINKED_LINKS_VERSION) {
            return Err(LinkedLinksError::UnsupportedVersion);
        }
        let Some(profiles_value) = root.remove(PROFILES_KEY) else {
            return Err(LinkedLinksError::MalformedRecord);
        };
        let Value::Object(profiles) = profiles_value else {
            return Err(LinkedLinksError::MalformedRecord);
        };
        if profiles.len() > MAX_LINKED_PROFILES {
            return Err(LinkedLinksError::ProfileLimit);
        }
        let mut record = Self {
            profiles: BTreeMap::new(),
            extra: keep_unknown(root),
        };
        for (name, value) in profiles {
            let profile = ProfileKey::parse(&name).map_err(|_| LinkedLinksError::InvalidProfile)?;
            let Value::Object(mut fields) = value else {
                return Err(LinkedLinksError::MalformedRecord);
            };
            let Some(servers_value) = fields.remove(SERVERS_KEY) else {
                return Err(LinkedLinksError::MalformedRecord);
            };
            let Value::Array(servers) = servers_value else {
                return Err(LinkedLinksError::MalformedRecord);
            };
            if servers.len() > MAX_LINKED_SERVERS {
                return Err(LinkedLinksError::ServerLimit);
            }
            let mut unique: Vec<ServerKey> = Vec::new();
            for item in servers {
                let Value::String(text) = item else {
                    return Err(LinkedLinksError::MalformedRecord);
                };
                let server =
                    ServerKey::parse_stored(&text).map_err(|_| LinkedLinksError::InvalidServer)?;
                if !unique.contains(&server) {
                    unique.push(server);
                }
            }
            record.profiles.insert(
                profile,
                ProfileLinks {
                    servers: unique,
                    extra: keep_unknown(fields),
                },
            );
        }
        Ok(record)
    }

    /// Encode the record. The result is bounded by [`MAX_LINKED_LINKS_BYTES`].
    pub fn encode(&self) -> Result<String, LinkedLinksError> {
        let mut root = self.extra.clone();
        root.insert(VERSION_KEY.to_owned(), Value::from(LINKED_LINKS_VERSION));
        let mut profiles = Map::new();
        for (profile, entry) in &self.profiles {
            let mut fields = entry.extra.clone();
            fields.insert(
                SERVERS_KEY.to_owned(),
                Value::Array(
                    entry
                        .servers
                        .iter()
                        .map(|server| Value::String(server.as_str().to_owned()))
                        .collect(),
                ),
            );
            profiles.insert(profile.as_str().to_owned(), Value::Object(fields));
        }
        root.insert(PROFILES_KEY.to_owned(), Value::Object(profiles));
        let text = serde_json::to_string(&Value::Object(root))
            .map_err(|_| LinkedLinksError::MalformedRecord)?;
        if text.len() > MAX_LINKED_LINKS_BYTES {
            return Err(LinkedLinksError::RecordTooLarge);
        }
        Ok(text)
    }
}

/// Keep every field a newer version may have added, except credential-like
/// names: this record must never become a place a token is written back from.
fn keep_unknown(fields: Map<String, Value>) -> Map<String, Value> {
    fields
        .into_iter()
        .filter(|(name, _)| !kattri_guard::is_secret_like_key(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUID_A: &str = "11111111-2222-4333-8444-555555555555";
    const GUID_B: &str = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const URL_HASH: &str = "url-0123456789abcdef0123456789abcdef";

    fn server(guid: &str) -> ServerKey {
        ServerKey::from_guid(guid).expect("valid server guid")
    }

    fn profile(name: &str) -> ProfileKey {
        ProfileKey::parse(name).expect("valid profile")
    }

    #[test]
    fn record_round_trips_links_and_unknown_fields() {
        let text = format!(
            "{{\"version\":1,\"future\":{{\"keep\":[1,true,\"x\"]}},\"profiles\":{{\
             \"default\":{{\"servers\":[\"{}\",\"{URL_HASH}\"],\"tab\":\"home\"}},\
             \"kids\":{{\"servers\":[]}}}}}}",
            GUID_A.to_ascii_uppercase()
        );
        let decoded = LinkedProfileLinks::decode(&text).expect("decode");
        let expected = vec![
            server(GUID_A),
            ServerKey::parse_stored(URL_HASH).expect("url hash"),
        ];
        assert_eq!(
            decoded.links_for(&profile("default")),
            Some(expected.as_slice())
        );
        assert_eq!(
            decoded.links_for(&profile("kids")).map(<[ServerKey]>::len),
            Some(0)
        );
        assert_eq!(decoded.links_for(&profile("guest")), None);

        let encoded = decoded.encode().expect("encode");
        assert!(encoded.contains("\"future\""));
        assert!(encoded.contains("\"tab\""));
        assert_eq!(
            LinkedProfileLinks::decode(&encoded).expect("re-decode"),
            decoded
        );
    }

    #[test]
    fn links_are_scoped_per_profile() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut record = LinkedProfileLinks::new();
        record
            .set_links(profile("default"), vec![a.clone()])
            .expect("default links");
        record
            .set_links(profile("kids"), vec![b.clone()])
            .expect("kids links");

        assert_eq!(record.links_for(&profile("default")), Some(&[a][..]));
        assert_eq!(record.links_for(&profile("kids")), Some(&[b][..]));
        assert_eq!(record.links_for(&profile("guest")), None);

        record
            .set_links(profile("kids"), Vec::new())
            .expect("clear kids");
        assert_eq!(
            record.links_for(&profile("kids")).map(<[ServerKey]>::len),
            Some(0)
        );
        assert_eq!(
            record
                .links_for(&profile("default"))
                .map(<[ServerKey]>::len),
            Some(1)
        );
    }

    #[test]
    fn rename_moves_a_choice_and_remove_retires_it() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut record = LinkedProfileLinks::new();
        // `b` is deliberately excluded from this profile's set.
        record
            .set_links(profile("default"), vec![a.clone()])
            .expect("default links");
        record
            .set_links(profile("kids"), vec![b.clone()])
            .expect("kids links");

        assert!(record.rename_profile(&profile("default"), &profile("main")));
        assert_eq!(record.links_for(&profile("main")), Some(&[a][..]));
        assert_eq!(record.links_for(&profile("default")), None);
        assert!(!record.rename_profile(&profile("default"), &profile("other")));

        // The old name carries no entry, so reusing it cannot recover the
        // selection that moved to `main`.
        assert_eq!(record.links_for(&profile("default")), None);

        assert!(record.remove_profile(&profile("kids")));
        assert_eq!(record.links_for(&profile("kids")), None);
        assert!(!record.remove_profile(&profile("kids")));
    }

    #[test]
    fn duplicate_servers_are_dropped_and_order_is_kept() {
        let (a, b) = (server(GUID_A), server(GUID_B));
        let mut record = LinkedProfileLinks::new();
        record
            .set_links(profile("default"), vec![b.clone(), a.clone(), b.clone()])
            .expect("links");
        assert_eq!(record.links_for(&profile("default")), Some(&[b, a][..]));
    }

    #[test]
    fn malformed_or_future_records_are_refused() {
        for bad in [
            "",
            "not json",
            "[]",
            "{\"version\":1}",
            "{\"version\":1,\"profiles\":[]}",
            "{\"version\":1,\"profiles\":{\"default\":[]}}",
            "{\"version\":1,\"profiles\":{\"default\":{\"servers\":\"x\"}}}",
            "{\"version\":1,\"profiles\":{\"default\":{\"servers\":[1]}}}",
        ] {
            assert_eq!(
                LinkedProfileLinks::decode(bad),
                Err(LinkedLinksError::MalformedRecord),
                "{bad}"
            );
        }
        assert_eq!(
            LinkedProfileLinks::decode("{\"version\":2,\"profiles\":{}}"),
            Err(LinkedLinksError::UnsupportedVersion)
        );
        assert_eq!(
            LinkedProfileLinks::decode(&" ".repeat(MAX_LINKED_LINKS_BYTES + 1)),
            Err(LinkedLinksError::RecordTooLarge)
        );
    }

    #[test]
    fn a_stored_url_or_bad_key_is_refused_without_echoing_it() {
        let text = "{\"version\":1,\"profiles\":{\"default\":{\"servers\":[\"https://media.example/?api_key=secret\"]}}}";
        let error = LinkedProfileLinks::decode(text).expect_err("url must be refused");
        assert_eq!(error, LinkedLinksError::InvalidServer);
        let shown = error.to_string();
        assert!(!shown.contains("media.example"));
        assert!(!shown.contains("secret"));

        for bad in ["", "url-", "url-xyz", "url-0123", "http://a.example"] {
            assert!(
                ServerKey::parse_stored(bad).is_err(),
                "{bad:?} must not parse"
            );
        }
        let too_long = format!("{GUID_A}0");
        assert!(ServerKey::parse_stored(&too_long).is_err());
        assert_eq!(
            ServerKey::parse_stored(&URL_HASH.to_ascii_uppercase()),
            ServerKey::parse_stored(URL_HASH)
        );
    }

    #[test]
    fn credential_like_unknown_fields_are_not_written_back() {
        let text = "{\"version\":1,\"access_token\":\"abc\",\"future\":1,\"profiles\":{\"default\":{\"servers\":[],\"password\":\"x\",\"tab\":\"home\"}}}";
        let decoded = LinkedProfileLinks::decode(text).expect("decode");
        let encoded = decoded.encode().expect("encode");
        assert!(!encoded.contains("access_token"));
        assert!(!encoded.contains("password"));
        assert!(encoded.contains("\"future\":1"));
        assert!(encoded.contains("\"tab\":\"home\""));
    }

    #[test]
    fn profile_and_server_lists_are_bounded() {
        let mut record = LinkedProfileLinks::new();
        for index in 0..MAX_LINKED_PROFILES {
            record
                .set_links(profile(&format!("profile-{index}")), Vec::new())
                .expect("profile within bound");
        }
        assert_eq!(
            record.set_links(profile("one-too-many"), Vec::new()),
            Err(LinkedLinksError::ProfileLimit)
        );

        let servers: Vec<ServerKey> = (0..=MAX_LINKED_SERVERS)
            .filter_map(|index| {
                ServerKey::from_guid(&format!("00000000-0000-4000-8000-{index:012x}")).ok()
            })
            .collect();
        assert_eq!(servers.len(), MAX_LINKED_SERVERS + 1);
        let mut record = LinkedProfileLinks::new();
        assert_eq!(
            record.set_links(profile("default"), servers),
            Err(LinkedLinksError::ServerLimit)
        );
    }

    #[test]
    fn the_record_holds_keys_only_never_urls_or_tokens() {
        let mut record = LinkedProfileLinks::new();
        record
            .set_links(
                profile("default"),
                vec![
                    server(GUID_A),
                    ServerKey::parse_stored(URL_HASH).expect("hash"),
                ],
            )
            .expect("links");
        let encoded = record.encode().expect("encode");
        assert!(!encoded.contains("://"));
        assert!(!encoded.contains("token"));
        assert!(!encoded.contains("password"));
        assert!(encoded.contains(GUID_A));
    }
}
