//! Remote control of other Jellyfin sessions ("Play On"): the session list the
//! signed-in user may control, and play, pause, resume and seek commands.
//!
//! Routes follow the stable OpenAPI operations already recorded in
//! [`crate::remote_command`]: `GET /Sessions` (`GetSessions`, filtered by
//! `controllableByUserId`), `POST /Sessions/{sessionId}/Playing`
//! (`SendPlayCommand`) and `POST /Sessions/{sessionId}/Playing/{command}`
//! (`SendPlaystateCommand`). No live server was checked; the tests below use
//! loopback stubs only.
//!
//! The session DTO keeps only display fields and the target's persistent
//! `DeviceId`, which is used to remember a Play On device and is never rendered.
//! Endpoint addresses, capabilities, supported commands, transcoding info,
//! queues and every other `BaseItemDto` field are dropped while decoding, so no
//! media path, stream URL or token can reach the UI through this type.

use reqwest::{Method, StatusCode};
use serde::Deserialize;
use url::Url;

use crate::remote_command::{self, PlaystateCommand};
use crate::{ApiError, JellyfinClient, JellyfinTicks, Session, decode_response, home};

/// Upper bound on the sessions [`JellyfinClient::controllable_sessions`] returns.
pub const MAX_REMOTE_SESSIONS: usize = 100;

fn validate_remote_target(session: &Session, target: &str) -> Result<(), ApiError> {
    home::validate_id(target)?;
    if session
        .session_info
        .as_ref()
        .and_then(|info| info.id.as_deref())
        == Some(target)
    {
        return Err(ApiError::InvalidResponse);
    }
    Ok(())
}

/// One other session the signed-in user may control (`GET /Sessions`).
///
/// Only display fields and the persistent `DeviceId` are modeled. `Debug` may
/// print that identifier, but never the server's endpoint, capabilities or
/// playback paths.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", default)]
pub struct RemoteSession {
    pub id: String,
    /// Persistent installation identifier (`DeviceId`). It survives a new session
    /// id and is used only to remember and re-find the Play On target, never rendered.
    #[serde(default, rename = "DeviceId")]
    pub device_id: Option<String>,
    pub user_name: Option<String>,
    pub client: Option<String>,
    pub device_name: Option<String>,
    pub device_type: Option<String>,
    pub application_version: Option<String>,
    pub is_active: Option<bool>,
    pub supports_remote_control: Option<bool>,
    #[serde(rename = "NowPlayingItem")]
    pub now_playing: Option<RemoteNowPlaying>,
    #[serde(rename = "PlayState")]
    pub play_state: Option<RemotePlayState>,
}

impl RemoteSession {
    /// Whether the target client accepts remote commands (`SupportsRemoteControl`).
    ///
    /// An absent or false flag is not controllable; the UI shows such a row
    /// disabled with a reason instead of hiding it.
    pub fn controllable(&self) -> bool {
        self.supports_remote_control == Some(true)
    }
}

/// The item currently playing in a remote session (`NowPlayingItem`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", default)]
pub struct RemoteNowPlaying {
    pub id: Option<String>,
    pub name: Option<String>,
    /// Upstream `Type`, for example `Movie` or `Episode`.
    #[serde(rename = "Type")]
    pub kind: Option<String>,
    pub run_time_ticks: Option<i64>,
}

/// Playback state of a remote session (`PlayState`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", default)]
pub struct RemotePlayState {
    pub position_ticks: Option<i64>,
    pub is_paused: Option<bool>,
    pub can_seek: Option<bool>,
    pub volume_level: Option<i32>,
    pub is_muted: Option<bool>,
}

impl JellyfinClient {
    /// Other sessions the signed-in user may control (`GET /Sessions`).
    ///
    /// The server's list is neither widened nor re-queried: it is asked for
    /// `controllableByUserId` of the session user, the caller's own session is
    /// removed by session or installation ID, and the rest is truncated to
    /// [`MAX_REMOTE_SESSIONS`].
    pub async fn controllable_sessions(
        &self,
        session: &Session,
    ) -> Result<Vec<RemoteSession>, ApiError> {
        let url = self.endpoint(&["Sessions"]);
        let request = self
            .http
            .request(Method::GET, url)
            .query(&[("controllableByUserId", session.user.id.as_str())]);
        let request = self.add_metadata(request, Some(session.access_token.as_str()));
        let response = request.send().await.map_err(crate::transport_error)?;
        let sessions: Vec<RemoteSession> = decode_response(response).await?;
        Ok(sessions
            .into_iter()
            // Never list this installation itself.
            .filter(|remote| remote.device_id.as_deref() != Some(self.config.device_id.as_str()))
            .filter(|remote| validate_remote_target(session, &remote.id).is_ok())
            .take(MAX_REMOTE_SESSIONS)
            .collect())
    }

    /// Start `item_id` on another session (`POST /Sessions/{id}/Playing`).
    ///
    /// Only `PlayNow` is sent, with exactly one item id. `start_position_ticks`
    /// is optional and must be non-negative.
    pub async fn remote_play_item(
        &self,
        session: &Session,
        target_session_id: &str,
        item_id: &str,
        start_position_ticks: Option<JellyfinTicks>,
    ) -> Result<(), ApiError> {
        validate_remote_target(session, target_session_id)?;
        if !remote_command::usable_item_id(item_id) {
            return Err(ApiError::InvalidResponse);
        }
        let mut query = vec![
            ("playCommand", "PlayNow".to_owned()),
            ("itemIds", item_id.to_owned()),
        ];
        if let Some(position) = start_position_ticks {
            query.push(("startPositionTicks", checked_ticks(position)?.to_string()));
        }
        let url = self.endpoint(&["Sessions", target_session_id, "Playing"]);
        self.send_remote_command(session, url, &query).await
    }

    /// Pause another session (`POST /Sessions/{id}/Playing/Pause`).
    pub async fn remote_pause(
        &self,
        session: &Session,
        target_session_id: &str,
    ) -> Result<(), ApiError> {
        self.send_playstate(session, target_session_id, PlaystateCommand::Pause, None)
            .await
    }

    /// Resume another session (`POST /Sessions/{id}/Playing/Unpause`).
    pub async fn remote_resume(
        &self,
        session: &Session,
        target_session_id: &str,
    ) -> Result<(), ApiError> {
        self.send_playstate(session, target_session_id, PlaystateCommand::Unpause, None)
            .await
    }

    /// Seek another session (`POST /Sessions/{id}/Playing/Seek?seekPositionTicks=...`).
    pub async fn remote_seek(
        &self,
        session: &Session,
        target_session_id: &str,
        position: JellyfinTicks,
    ) -> Result<(), ApiError> {
        self.send_playstate(
            session,
            target_session_id,
            PlaystateCommand::Seek,
            Some(position),
        )
        .await
    }

    /// Stop playback on another session (`POST /Sessions/{id}/Playing/Stop`).
    pub async fn remote_stop(
        &self,
        session: &Session,
        target_session_id: &str,
    ) -> Result<(), ApiError> {
        self.send_playstate(session, target_session_id, PlaystateCommand::Stop, None)
            .await
    }

    /// Skip to the next item on another session (`POST /Sessions/{id}/Playing/NextTrack`).
    pub async fn remote_next_track(
        &self,
        session: &Session,
        target_session_id: &str,
    ) -> Result<(), ApiError> {
        self.send_playstate(
            session,
            target_session_id,
            PlaystateCommand::NextTrack,
            None,
        )
        .await
    }

    /// Skip to the previous item on another session (`POST /Sessions/{id}/Playing/PreviousTrack`).
    pub async fn remote_previous_track(
        &self,
        session: &Session,
        target_session_id: &str,
    ) -> Result<(), ApiError> {
        self.send_playstate(
            session,
            target_session_id,
            PlaystateCommand::PreviousTrack,
            None,
        )
        .await
    }

    /// Set volume (0..=100) on another session (`POST /Sessions/{id}/Command`).
    pub async fn remote_set_volume(
        &self,
        session: &Session,
        target_session_id: &str,
        volume: u8,
    ) -> Result<(), ApiError> {
        validate_remote_target(session, target_session_id)?;
        let url = self.endpoint(&["Sessions", target_session_id, "Command"]);
        let body = serde_json::json!({
            "Name": "SetVolume",
            "Arguments": { "Volume": volume.min(100).to_string() },
        });
        let request = self.http.request(Method::POST, url).json(&body);
        let request = self.add_metadata(request, Some(session.access_token.as_str()));
        let response = request.send().await.map_err(crate::transport_error)?;
        command_status(response)
    }

    /// Toggle mute on another session (`POST /Sessions/{id}/Command`).
    pub async fn remote_toggle_mute(
        &self,
        session: &Session,
        target_session_id: &str,
    ) -> Result<(), ApiError> {
        validate_remote_target(session, target_session_id)?;
        let url = self.endpoint(&["Sessions", target_session_id, "Command"]);
        let body = serde_json::json!({ "Name": "ToggleMute" });
        let request = self.http.request(Method::POST, url).json(&body);
        let request = self.add_metadata(request, Some(session.access_token.as_str()));
        let response = request.send().await.map_err(crate::transport_error)?;
        command_status(response)
    }

    /// Display a short on-screen message on another session (`POST /Sessions/{id}/Message`).
    pub async fn remote_send_message(
        &self,
        session: &Session,
        target_session_id: &str,
        header: &str,
        text: &str,
    ) -> Result<(), ApiError> {
        validate_remote_target(session, target_session_id)?;
        self.send_session_message(session, target_session_id, header, text)
            .await
    }

    async fn send_playstate(
        &self,
        session: &Session,
        target_session_id: &str,
        command: PlaystateCommand,
        seek_position: Option<JellyfinTicks>,
    ) -> Result<(), ApiError> {
        validate_remote_target(session, target_session_id)?;
        let url = self.endpoint(&[
            "Sessions",
            target_session_id,
            "Playing",
            command.as_api_value(),
        ]);
        let query = match seek_position {
            Some(position) => vec![("seekPositionTicks", checked_ticks(position)?.to_string())],
            None => Vec::new(),
        };
        self.send_remote_command(session, url, &query).await
    }

    /// Send one authenticated command and map its bodiless answer to a typed error.
    async fn send_remote_command(
        &self,
        session: &Session,
        url: Url,
        query: &[(&str, String)],
    ) -> Result<(), ApiError> {
        let mut request = self.http.request(Method::POST, url);
        if !query.is_empty() {
            request = request.query(query);
        }
        let request = self.add_metadata(request, Some(session.access_token.as_str()));
        let response = request.send().await.map_err(crate::transport_error)?;
        command_status(response)
    }
}

/// A non-negative tick count, or [`ApiError::InvalidConfiguration`].
fn checked_ticks(position: JellyfinTicks) -> Result<i64, ApiError> {
    let ticks = position.as_ticks();
    if ticks < 0 {
        return Err(ApiError::InvalidConfiguration);
    }
    Ok(ticks)
}

/// Map the status of a command response. Command answers carry no body the
/// client reads, so only the status and `Retry-After` matter.
fn command_status(response: reqwest::Response) -> Result<(), ApiError> {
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;
    use std::time::Duration;

    use reqwest::StatusCode;

    use super::{MAX_REMOTE_SESSIONS, RemoteSession};
    use crate::test_support::{params, request_url, serve_once};
    use crate::{
        ApiError, ClientConfig, ErrorClass, JellyfinClient, JellyfinTicks, Session, SessionInfoDto,
        UserDto,
    };

    const NO_CONTENT: &[u8] = b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";

    fn session() -> Session {
        Session {
            access_token: "secret-token".into(),
            user: UserDto {
                policy: None,
                id: "user-1".into(),
                name: "Test user".into(),
                server_id: None,
            },
            server_id: None,
            session_info: Some(SessionInfoDto {
                id: Some("self-session".into()),
                user_id: Some("user-1".into()),
                device_id: None,
                client: None,
                device_name: None,
            }),
        }
    }

    fn session_without_info() -> Session {
        let mut session = session();
        session.session_info = None;
        session
    }

    fn client_for(address: SocketAddr) -> JellyfinClient {
        let config = ClientConfig::new(
            &format!("http://{address}"),
            "Kattri test",
            "test device",
            "device-id",
            "test-version",
        )
        .expect("valid loopback config");
        JellyfinClient::new(config).expect("loopback HTTP is allowed")
    }

    fn json_response(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    async fn pause_error(status_line: &str, headers: &str) -> ApiError {
        let response = format!(
            "HTTP/1.1 {status_line}\r\n{headers}Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let (address, server) = serve_once(response).await;
        let error = client_for(address)
            .remote_pause(&session(), "target-1")
            .await
            .expect_err("the stub answers with a failure status");
        server.await.expect("stub task");
        error
    }

    #[tokio::test]
    async fn lists_controllable_sessions_and_drops_private_fields() {
        let body = serde_json::json!([
            {
                "Id": "self-session",
                "UserName": "me",
                "DeviceName": "This device"
            },
            {
                "Id": "other-session",
                "UserName": "Ada",
                "Client": "Jellyfin Web",
                "DeviceName": "Living room TV",
                "DeviceType": "Tv",
                "ApplicationVersion": "10.10.0",
                "DeviceId": "other-device",
                "IsActive": true,
                "SupportsRemoteControl": true,
                "RemoteEndPoint": "10.0.0.5:54321",
                "Capabilities": {"PlayableMediaTypes": ["Video"]},
                "SupportedCommands": ["Pause", "Unpause"],
                "TranscodingInfo": {"VideoCodec": "h264"},
                "NowPlayingQueue": [{"Id": "queued-item"}],
                "PlaylistItemId": "playlist-entry",
                "ServerId": "server-1",
                "AdditionalUsers": [{"UserId": "user-2"}],
                "UserPrimaryImageTag": "image-tag",
                "AccessToken": "leaked-token",
                "NowPlayingItem": {
                    "Id": "item-1",
                    "Name": "Example Movie",
                    "Type": "Movie",
                    "RunTimeTicks": 7200000000_i64,
                    "Path": "C:\\private\\movie.mkv",
                    "MediaSources": [{"Path": "\\\\nas\\share\\movie.mkv"}]
                },
                "PlayState": {
                    "PositionTicks": 600000000_i64,
                    "IsPaused": true,
                    "CanSeek": true,
                    "MediaSourceId": "source-1"
                }
            }
        ])
        .to_string();
        let (address, server) = serve_once(json_response(&body)).await;
        let sessions = client_for(address)
            .controllable_sessions(&session())
            .await
            .expect("list sessions");
        let request = server.await.expect("stub task");

        let url = request_url(&request);
        assert_eq!(url.path(), "/Sessions");
        let query = params(&url);
        assert_eq!(query.len(), 1);
        assert_eq!(
            query.get("controllableByUserId").map(String::as_str),
            Some("user-1")
        );
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("authorization: mediabrowser"), "{request}");
        assert!(lower.contains("token=\"secret-token\""), "{request}");
        assert!(request.starts_with("GET "), "{request}");

        assert_eq!(sessions.len(), 1);
        let remote = &sessions[0];
        assert_eq!(remote.id, "other-session");
        assert_eq!(remote.user_name.as_deref(), Some("Ada"));
        assert_eq!(remote.client.as_deref(), Some("Jellyfin Web"));
        assert_eq!(remote.device_name.as_deref(), Some("Living room TV"));
        assert_eq!(remote.device_type.as_deref(), Some("Tv"));
        assert_eq!(remote.application_version.as_deref(), Some("10.10.0"));
        assert_eq!(remote.device_id.as_deref(), Some("other-device"));
        assert_eq!(remote.is_active, Some(true));
        assert!(remote.controllable());

        let now_playing = remote.now_playing.as_ref().expect("now playing");
        assert_eq!(now_playing.id.as_deref(), Some("item-1"));
        assert_eq!(now_playing.name.as_deref(), Some("Example Movie"));
        assert_eq!(now_playing.kind.as_deref(), Some("Movie"));
        assert_eq!(now_playing.run_time_ticks, Some(7_200_000_000));

        let play_state = remote.play_state.as_ref().expect("play state");
        assert_eq!(play_state.position_ticks, Some(600_000_000));
        assert_eq!(play_state.is_paused, Some(true));
        assert_eq!(play_state.can_seek, Some(true));

        let debug = format!("{remote:?}");
        for dropped in [
            "movie.mkv",
            "10.0.0.5",
            "leaked-token",
            "image-tag",
            "queued-item",
            "server-1",
            "h264",
        ] {
            assert!(!debug.contains(dropped), "{dropped} leaked: {debug}");
        }
    }

    #[tokio::test]
    async fn session_list_is_bounded() {
        let body: Vec<_> = (0..=MAX_REMOTE_SESSIONS)
            .map(|index| serde_json::json!({"Id": format!("session-{index}")}))
            .collect();
        let body = serde_json::Value::Array(body).to_string();
        let (address, server) = serve_once(json_response(&body)).await;
        let sessions = client_for(address)
            .controllable_sessions(&session())
            .await
            .expect("list sessions");
        server.await.expect("stub task");

        assert_eq!(sessions.len(), MAX_REMOTE_SESSIONS);
        assert_eq!(
            sessions.last().map(|session| session.id.as_str()),
            Some("session-99")
        );
    }

    #[tokio::test]
    async fn own_session_is_only_removed_when_its_id_is_known() {
        let (address, server) = serve_once(json_response(r#"[{"Id":"self-session"}]"#)).await;
        let sessions = client_for(address)
            .controllable_sessions(&session_without_info())
            .await
            .expect("list sessions");
        server.await.expect("stub task");

        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "self-session");
    }

    #[tokio::test]
    async fn restored_login_excludes_local_device_without_session_info() {
        let body = serde_json::json!([
            {"Id":"local", "DeviceId":"device-id"},
            {"Id":"other", "DeviceId":"other-device"}
        ])
        .to_string();
        let (address, server) = serve_once(json_response(&body)).await;
        let sessions = client_for(address)
            .controllable_sessions(&session_without_info())
            .await
            .unwrap();
        server.await.unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "other");
    }

    #[tokio::test]
    async fn list_authentication_failure_requires_sign_in() {
        let (address, server) = serve_once(
            b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await;
        let error = client_for(address)
            .controllable_sessions(&session())
            .await
            .expect_err("401 is an error");
        server.await.expect("stub task");

        assert_eq!(error.classify(), ErrorClass::AuthExpired);
        assert!(matches!(error, ApiError::ReauthenticationRequired));
    }

    #[tokio::test]
    async fn play_item_posts_play_now_with_one_item_and_position() {
        let (address, server) = serve_once(NO_CONTENT).await;
        client_for(address)
            .remote_play_item(
                &session(),
                "target-1",
                "item-1",
                Some(JellyfinTicks::from_ticks(600_000_000)),
            )
            .await
            .expect("play command");
        let request = server.await.expect("stub task");

        assert!(request.starts_with("POST "), "{request}");
        let url = request_url(&request);
        assert_eq!(url.path(), "/Sessions/target-1/Playing");
        let query = params(&url);
        assert_eq!(query.len(), 3);
        assert_eq!(
            query.get("playCommand").map(String::as_str),
            Some("PlayNow")
        );
        assert_eq!(query.get("itemIds").map(String::as_str), Some("item-1"));
        assert_eq!(
            query.get("startPositionTicks").map(String::as_str),
            Some("600000000")
        );
        let lower = request.to_ascii_lowercase();
        assert!(lower.contains("token=\"secret-token\""), "{request}");
    }

    #[tokio::test]
    async fn play_item_without_a_position_sends_no_position_key() {
        let (address, server) = serve_once(NO_CONTENT).await;
        client_for(address)
            .remote_play_item(&session(), "target-1", "item-1", None)
            .await
            .expect("play command");
        let request = server.await.expect("stub task");

        let query = params(&request_url(&request));
        assert_eq!(query.len(), 2);
        assert!(!query.contains_key("startPositionTicks"));
    }

    #[tokio::test]
    async fn pause_and_resume_post_their_playstate_routes() {
        for (pause, command) in [(true, "Pause"), (false, "Unpause")] {
            let (address, server) = serve_once(NO_CONTENT).await;
            let client = client_for(address);
            if pause {
                client
                    .remote_pause(&session(), "target-1")
                    .await
                    .expect("pause");
            } else {
                client
                    .remote_resume(&session(), "target-1")
                    .await
                    .expect("resume");
            }
            let request = server.await.expect("stub task");
            let line = request.lines().next().expect("request line");
            assert_eq!(
                line,
                format!("POST /Sessions/target-1/Playing/{command} HTTP/1.1")
            );
        }
    }

    #[tokio::test]
    async fn seek_posts_the_seek_route_with_ticks() {
        let (address, server) = serve_once(NO_CONTENT).await;
        client_for(address)
            .remote_seek(&session(), "target-1", JellyfinTicks::from_ticks(42))
            .await
            .expect("seek");
        let request = server.await.expect("stub task");

        let url = request_url(&request);
        assert_eq!(url.path(), "/Sessions/target-1/Playing/Seek");
        assert_eq!(
            params(&url).get("seekPositionTicks").map(String::as_str),
            Some("42")
        );
    }

    #[tokio::test]
    async fn command_failures_are_typed() {
        assert!(matches!(
            pause_error("401 Unauthorized", "").await,
            ApiError::ReauthenticationRequired
        ));
        assert!(matches!(
            pause_error("403 Forbidden", "").await,
            ApiError::Forbidden
        ));
        assert!(matches!(
            pause_error("404 Not Found", "").await,
            ApiError::HttpStatus(status) if status == StatusCode::NOT_FOUND
        ));
        assert!(matches!(
            pause_error("400 Bad Request", "").await,
            ApiError::HttpStatus(status) if status == StatusCode::BAD_REQUEST
        ));
        let unavailable = pause_error("503 Service Unavailable", "Retry-After: 3\r\n").await;
        assert!(matches!(
            &unavailable,
            ApiError::Unavailable {
                status,
                retry_after: Some(wait),
            } if *status == StatusCode::SERVICE_UNAVAILABLE && *wait == Duration::from_secs(3)
        ));
        assert_eq!(unavailable.retry_after(), Some(Duration::from_secs(3)));
        assert_eq!(unavailable.classify(), ErrorClass::ServerUnavailable);
    }

    #[tokio::test]
    async fn a_vanished_session_is_not_found_and_not_retried() {
        let error = pause_error("404 Not Found", "").await;
        assert_eq!(error.classify(), ErrorClass::NotFound);
        assert!(!error.classify().is_retryable());
        // The stub serves exactly one request. A retry would find a closed listener
        // and surface as a transport error instead of this 404.
    }

    fn closed_loopback_client() -> JellyfinClient {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("reserve a port");
        let address = listener.local_addr().expect("reserved address");
        drop(listener);
        client_for(address)
    }

    #[tokio::test]
    async fn invalid_inputs_are_refused_before_any_request() {
        let client = closed_loopback_client();
        let session = session();

        let too_long_target = "x".repeat(129);
        for target in [
            "",
            ".",
            "..",
            "self-session",
            too_long_target.as_str(),
            "line\nbreak",
        ] {
            assert!(
                matches!(
                    client.remote_pause(&session, target).await,
                    Err(ApiError::InvalidResponse)
                ),
                "{target:?}"
            );
        }

        assert!(matches!(
            client
                .remote_play_item(&session, "self-session", "item-1", None)
                .await,
            Err(ApiError::InvalidResponse)
        ));
        let too_long_item = "x".repeat(65);
        for item in ["", "has space", "../escape", too_long_item.as_str()] {
            assert!(
                matches!(
                    client
                        .remote_play_item(&session, "target-1", item, None)
                        .await,
                    Err(ApiError::InvalidResponse)
                ),
                "{item:?}"
            );
        }

        assert!(matches!(
            client
                .remote_play_item(
                    &session,
                    "target-1",
                    "item-1",
                    Some(JellyfinTicks::from_ticks(-1))
                )
                .await,
            Err(ApiError::InvalidConfiguration)
        ));
        assert!(matches!(
            client
                .remote_seek(&session, "target-1", JellyfinTicks::from_ticks(-1))
                .await,
            Err(ApiError::InvalidConfiguration)
        ));
    }

    #[test]
    fn session_device_id_is_optional_and_kept_when_present() {
        let missing: RemoteSession =
            serde_json::from_str(r#"{"Id":"session-1"}"#).expect("session fixture");
        assert_eq!(missing.device_id, None);

        let present: RemoteSession =
            serde_json::from_str(r#"{"Id":"session-1","DeviceId":"device-1"}"#)
                .expect("session fixture");
        assert_eq!(present.device_id.as_deref(), Some("device-1"));
    }

    #[test]
    fn controllable_requires_an_explicit_true_flag() {
        for (json, expected) in [
            (r#"{"SupportsRemoteControl":true}"#, true),
            (r#"{"SupportsRemoteControl":false}"#, false),
            (r#"{}"#, false),
        ] {
            let remote: RemoteSession = serde_json::from_str(json).expect("session fixture");
            assert_eq!(remote.controllable(), expected, "{json}");
        }
    }
}
