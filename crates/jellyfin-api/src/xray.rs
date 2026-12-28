//! Client support for the Jellyfin X-Ray plugin's OpenAPI v0.1.10 timeline API.
//!
//! The plugin exposes whether it is installed (`GET /XRay/Info`) and the timeline of one
//! media source (`GET /XRay/Items/{itemId}`). A timeline lists the cast once and a set of
//! scenes that index into that list by position, in seconds.

use std::collections::HashSet;

use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::{ApiError, JellyfinClient, Session, home};

/// Largest `/XRay/Info` response accepted on the wire.
pub const MAX_XRAY_INFO_BYTES: usize = 64 * 1024;
/// Largest `/XRay/Items/{itemId}` timeline accepted on the wire.
pub const MAX_XRAY_TIMELINE_BYTES: usize = 2 * 1024 * 1024;

/// Information returned by `GET /XRay/Info` when the plugin is installed.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct XRayInfo {
    #[serde(rename = "Version", alias = "version")]
    pub version: Option<String>,
}

/// One actor or character in a title's X-Ray cast.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct XRayPerson {
    #[serde(rename = "Id", alias = "id")]
    pub id: String,
    #[serde(rename = "Name", alias = "name")]
    pub name: String,
    #[serde(rename = "Role", alias = "role")]
    pub role: Option<String>,
}

/// One stretch of a title during which a stable set of people is on screen.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct XRayScene {
    #[serde(rename = "Start", alias = "start")]
    pub start: f64,
    #[serde(rename = "End", alias = "end")]
    pub end: f64,
    #[serde(rename = "People", alias = "people")]
    pub people: Vec<usize>,
}

/// The X-Ray timeline of one media source.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct XRayTimeline {
    #[serde(rename = "Preview", alias = "preview")]
    pub preview: bool,
    #[serde(rename = "People", alias = "people")]
    pub people: Vec<XRayPerson>,
    #[serde(rename = "Scenes", alias = "scenes")]
    pub scenes: Vec<XRayScene>,
}

impl XRayTimeline {
    /// The playback controls only need presence. Avoid allocating cast lists every frame.
    pub fn has_people_at(&self, seconds: f64) -> bool {
        seconds.is_finite()
            && seconds >= 0.0
            && self.scenes.iter().any(|scene| {
                scene.start <= seconds
                    && seconds < scene.end
                    && scene.people.iter().any(|&index| index < self.people.len())
            })
    }

    /// People on screen at `position_secs`, in scene order and without repeated indices.
    ///
    /// A scene matches when `start <= position_secs < end`. Non-finite or negative positions
    /// return nobody, out-of-range person indices are ignored, and repeated indices within or
    /// across overlapping scenes are listed once.
    pub fn people_at(&self, position_secs: f64) -> Vec<&XRayPerson> {
        if !position_secs.is_finite() || position_secs < 0.0 {
            return Vec::new();
        }
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for scene in &self.scenes {
            if scene.start <= position_secs && position_secs < scene.end {
                for &index in &scene.people {
                    if !seen.insert(index) {
                        continue;
                    }
                    if let Some(person) = self.people.get(index) {
                        result.push(person);
                    }
                }
            }
        }
        result
    }
}

impl JellyfinClient {
    /// Check whether the X-Ray plugin is installed (`GET /XRay/Info`).
    ///
    /// A 404 means the plugin is absent or older than v0.1.10 and returns `None`.
    pub async fn xray_info(&self, session: &Session) -> Result<Option<XRayInfo>, ApiError> {
        let url = self.endpoint(&["XRay", "Info"]);
        let request = self.add_metadata(
            self.http.request(Method::GET, url),
            Some(session.access_token.as_str()),
        );
        let response = request.send().await.map_err(crate::transport_error)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let info: XRayInfo = read_bounded_json(response, MAX_XRAY_INFO_BYTES).await?;
        Ok(Some(info))
    }

    /// Fetch the X-Ray timeline for one item or media source
    /// (`GET /XRay/Items/{itemId}`).
    ///
    /// A 404 means the title is not analysed, is not visible to the user, or the plugin is
    /// missing, and returns `None`.
    pub async fn xray_item(
        &self,
        session: &Session,
        item_id: &str,
    ) -> Result<Option<XRayTimeline>, ApiError> {
        validate_xray_item_id(item_id)?;
        let url = self.endpoint(&["XRay", "Items", item_id]);
        let request = self.add_metadata(
            self.http.request(Method::GET, url),
            Some(session.access_token.as_str()),
        );
        let response = request.send().await.map_err(crate::transport_error)?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let timeline: XRayTimeline = read_bounded_json(response, MAX_XRAY_TIMELINE_BYTES).await?;
        Ok(Some(timeline))
    }
}

/// Reject identifiers that could change the route or query. Jellyfin IDs are normally 32
/// hex digits, optionally dashed, but local test IDs may use other simple characters.
fn validate_xray_item_id(item_id: &str) -> Result<(), ApiError> {
    home::validate_id(item_id)?;
    if item_id.chars().any(|character| {
        matches!(character, '/' | '\\' | '?' | '#' | '%') || character.is_whitespace()
    }) || matches!(item_id, "." | "..")
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(())
}

/// Decode a bounded JSON body, mapping HTTP errors the same way as other API calls.
async fn read_bounded_json<T: DeserializeOwned>(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<T, ApiError> {
    let status = response.status();
    if status == StatusCode::UNAUTHORIZED {
        return Err(ApiError::ReauthenticationRequired);
    }
    if status == StatusCode::FORBIDDEN {
        return Err(ApiError::Forbidden);
    }
    if !status.is_success() {
        return Err(crate::status_error(status, response.headers()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(ApiError::JsonResponseTooLarge);
    }
    let mut body =
        Vec::with_capacity(response.content_length().unwrap_or(0).min(limit as u64) as usize);
    while let Some(chunk) = response.chunk().await.map_err(crate::transport_error)? {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(ApiError::JsonResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| ApiError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::{XRayInfo, XRayPerson, XRayScene, XRayTimeline, validate_xray_item_id};

    fn sample_timeline() -> XRayTimeline {
        XRayTimeline {
            preview: false,
            people: vec![
                XRayPerson {
                    id: "a".into(),
                    name: "Cary Grant".into(),
                    role: Some("Peter Joshua".into()),
                },
                XRayPerson {
                    id: "b".into(),
                    name: "Audrey Hepburn".into(),
                    role: None,
                },
                XRayPerson {
                    id: "c".into(),
                    name: "James Coburn".into(),
                    role: Some("Tex Panthollow".into()),
                },
            ],
            scenes: vec![
                XRayScene {
                    start: 0.0,
                    end: 29.029,
                    people: vec![2],
                },
                XRayScene {
                    start: 29.029,
                    end: 40.04,
                    people: vec![1, 2],
                },
            ],
        }
    }

    #[test]
    fn xray_api_decodes_pascal_case_payloads() {
        let info: XRayInfo = serde_json::from_str(r#"{"Version":"0.1.10"}"#).expect("valid info");
        assert_eq!(info.version.as_deref(), Some("0.1.10"));

        let body = r#"{
            "Preview": true,
            "People": [
                {"Id": "61b0d738788a93e5906342b0022382d9", "Name": "Cary Grant", "Role": "Peter Joshua"},
                {"Id": "6bd6346cf19e79aa2bcb96f33f637860", "Name": "Audrey Hepburn"}
            ],
            "Scenes": [
                {"Start": 0, "End": 29.029, "People": [1]},
                {"Start": 29.029, "End": 40.04, "People": [0, 1]}
            ]
        }"#;
        let timeline: XRayTimeline = serde_json::from_str(body).expect("valid timeline");
        assert!(timeline.preview);
        assert_eq!(timeline.people.len(), 2);
        assert_eq!(timeline.people[0].id, "61b0d738788a93e5906342b0022382d9");
        assert_eq!(timeline.people[0].name, "Cary Grant");
        assert_eq!(timeline.people[0].role.as_deref(), Some("Peter Joshua"));
        assert_eq!(timeline.people[1].role, None);
        assert_eq!(timeline.scenes[1].people, vec![0, 1]);
    }

    #[test]
    fn xray_api_accepts_camel_case_aliases_and_missing_optional_fields() {
        let info: XRayInfo = serde_json::from_str(r#"{"version":"0.1.10"}"#).expect("info");
        assert_eq!(info.version.as_deref(), Some("0.1.10"));
        assert_eq!(
            serde_json::from_str::<XRayInfo>("{}").expect("empty info"),
            XRayInfo::default()
        );

        let body = r#"{
            "preview": false,
            "people": [
                {"id": "p1", "name": "Cary Grant", "role": "Peter Joshua"},
                {"id": "p2", "name": "Audrey Hepburn"}
            ],
            "scenes": [
                {"start": 1.5, "end": 5.0, "people": [0, 1]}
            ]
        }"#;
        let timeline: XRayTimeline = serde_json::from_str(body).expect("valid timeline");
        assert!(!timeline.preview);
        assert_eq!(timeline.people[0].id, "p1");
        assert_eq!(timeline.people[0].role.as_deref(), Some("Peter Joshua"));
        assert_eq!(timeline.scenes[0].start, 1.5);
        assert_eq!(timeline.scenes[0].end, 5.0);
        assert_eq!(timeline.scenes[0].people, vec![0, 1]);
    }

    #[test]
    fn xray_presence_agrees_with_visible_people() {
        let timeline = sample_timeline();
        for position in [f64::NAN, -1.0, 0.0, 29.029, 40.04, f64::INFINITY] {
            assert_eq!(
                timeline.has_people_at(position),
                !timeline.people_at(position).is_empty()
            );
        }
    }

    #[test]
    fn xray_people_at_uses_half_open_scene_boundaries() {
        let timeline = sample_timeline();
        let at = |position| {
            timeline
                .people_at(position)
                .into_iter()
                .map(|person| person.name.as_str())
                .collect::<Vec<_>>()
        };
        assert!(at(-1.0).is_empty());
        assert_eq!(at(0.0), vec!["James Coburn"]);
        assert_eq!(at(29.028), vec!["James Coburn"]);
        assert_eq!(at(29.029), vec!["Audrey Hepburn", "James Coburn"]);
        assert_eq!(at(40.039), vec!["Audrey Hepburn", "James Coburn"]);
        assert!(at(40.04).is_empty());
        assert!(at(f64::NAN).is_empty());
        assert!(at(f64::INFINITY).is_empty());
        assert!(at(f64::NEG_INFINITY).is_empty());
    }

    #[test]
    fn xray_people_at_deduplicates_and_ignores_out_of_range_indices() {
        let timeline = XRayTimeline {
            preview: false,
            people: vec![
                XRayPerson {
                    id: "a".into(),
                    name: "Cary Grant".into(),
                    role: None,
                },
                XRayPerson {
                    id: "b".into(),
                    name: "Audrey Hepburn".into(),
                    role: None,
                },
            ],
            scenes: vec![
                XRayScene {
                    start: 0.0,
                    end: 10.0,
                    people: vec![1, 1, 99, 0],
                },
                XRayScene {
                    start: 5.0,
                    end: 15.0,
                    people: vec![0, 2, 1],
                },
            ],
        };
        let names: Vec<&str> = timeline
            .people_at(6.0)
            .into_iter()
            .map(|person| person.name.as_str())
            .collect();
        assert_eq!(names, vec!["Audrey Hepburn", "Cary Grant"]);
    }

    #[test]
    fn xray_item_ids_reject_path_traversal_queries_and_whitespace() {
        for valid in [
            "a3eb27c01b3efd7685f6f2f17e20bc2c",
            "a3eb27c0-1b3e-fd76-85f6-f2f17e20bc2c",
            "item-1",
        ] {
            assert!(validate_xray_item_id(valid).is_ok(), "{valid:?}");
        }
        for invalid in [
            "",
            ".",
            "..",
            "../Users",
            "folder/item",
            "folder\\item",
            "item?userId=x",
            "item#fragment",
            "%2e%2e",
            "item id",
            "item\nid",
        ] {
            assert!(validate_xray_item_id(invalid).is_err(), "{invalid:?}");
        }
    }
}
