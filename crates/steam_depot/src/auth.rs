//! Steam QR-code sign-in (Steam's public `Authentication` service), then a CM session from the refresh token.
//! No password is ever asked for; tokens live only in [`SteamLogin`] and are never logged.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use protobuf::{EnumOrUnknown, Message, MessageField};
use steam_vent::{Connection, ServerList};
use steam_vent_proto_steam::steammessages_auth_steamclient::{
    CAuthentication_BeginAuthSessionViaQR_Request, CAuthentication_BeginAuthSessionViaQR_Response,
    CAuthentication_DeviceDetails, CAuthentication_PollAuthSessionStatus_Request,
    CAuthentication_PollAuthSessionStatus_Response, EAuthTokenPlatformType,
};

use crate::{Error, Result};

/// The two `Authentication` calls the QR flow makes; a fake stands in for Steam in tests.
pub trait AuthTransport {
    fn begin_qr(
        &self,
        request: CAuthentication_BeginAuthSessionViaQR_Request,
    ) -> impl Future<Output = Result<CAuthentication_BeginAuthSessionViaQR_Response>>;
    fn poll(
        &self,
        request: CAuthentication_PollAuthSessionStatus_Request,
    ) -> impl Future<Output = Result<CAuthentication_PollAuthSessionStatus_Response>>;
}

/// Steam's Web API with protobuf bodies (`input_protobuf_encoded`), which needs no session.
pub struct WebApiTransport {
    client: reqwest::Client,
}

impl Default for WebApiTransport {
    fn default() -> Self {
        Self { client: reqwest::Client::new() }
    }
}

impl WebApiTransport {
    async fn call<Request: Message, Response: Message>(&self, method: &str, request: &Request) -> Result<Response> {
        let encoded = BASE64_STANDARD.encode(request.write_to_bytes().map_err(protocol)?);
        let body = format!("input_protobuf_encoded={}", encoded.replace('+', "%2B").replace('/', "%2F").replace('=', "%3D"));
        let response = self
            .client
            .post(format!("https://api.steampowered.com/IAuthenticationService/{method}/v1/"))
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await
            .map_err(|error| Error::Network(error.without_url().to_string()))?;
        let status = response.status();
        let eresult = response.headers().get("x-eresult").and_then(|value| value.to_str().ok()).map(str::to_owned);
        if !status.is_success() || eresult.as_deref().is_some_and(|code| code != "1") {
            return Err(Error::Steam(format!("{method} failed (HTTP {status}, EResult {})", eresult.unwrap_or_default())));
        }
        let bytes = response.bytes().await.map_err(|error| Error::Network(error.without_url().to_string()))?;
        Response::parse_from_bytes(&bytes).map_err(protocol)
    }
}

impl AuthTransport for WebApiTransport {
    async fn begin_qr(
        &self,
        request: CAuthentication_BeginAuthSessionViaQR_Request,
    ) -> Result<CAuthentication_BeginAuthSessionViaQR_Response> {
        self.call("BeginAuthSessionViaQR", &request).await
    }

    async fn poll(
        &self,
        request: CAuthentication_PollAuthSessionStatus_Request,
    ) -> Result<CAuthentication_PollAuthSessionStatus_Response> {
        self.call("PollAuthSessionStatus", &request).await
    }
}

fn protocol(error: protobuf::Error) -> Error {
    Error::Steam(format!("malformed Steam response: {error}"))
}

/// A signed-in Steam account for this process only: never persisted, never printed.
#[derive(Clone)]
pub struct SteamLogin {
    account_name: String,
    refresh_token: String,
}

impl fmt::Debug for SteamLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SteamLogin").field("account_name", &self.account_name).finish_non_exhaustive()
    }
}

impl SteamLogin {
    pub fn account_name(&self) -> &str {
        &self.account_name
    }

    /// A fresh CM session (each download opens its own; a long-idle one may have dropped).
    pub async fn connect(&self) -> Result<Connection> {
        let servers = ServerList::discover().await.map_err(|error| Error::Network(error.to_string()))?;
        // steam-vent's own password login also signs in to the CM with the refresh token.
        Connection::access(&servers, &self.account_name, &self.refresh_token)
            .await
            .map_err(|error| Error::Steam(format!("Steam sign-in failed: {error}")))
    }
}

/// Shows `on_challenge(url)` as a QR code until the Steam mobile app approves it. Steam may rotate the
/// challenge while waiting; each new URL is passed to `on_challenge` again. Cancel by dropping the future.
pub async fn qr_login<T: AuthTransport>(transport: &T, mut on_challenge: impl FnMut(&str)) -> Result<SteamLogin> {
    let begin = transport
        .begin_qr(CAuthentication_BeginAuthSessionViaQR_Request {
            device_friendly_name: Some("BACUP".into()),
            platform_type: Some(EnumOrUnknown::new(EAuthTokenPlatformType::k_EAuthTokenPlatformType_SteamClient)),
            device_details: MessageField::some(CAuthentication_DeviceDetails {
                device_friendly_name: Some("BACUP".into()),
                platform_type: Some(EnumOrUnknown::new(EAuthTokenPlatformType::k_EAuthTokenPlatformType_SteamClient)),
                ..Default::default()
            }),
            website_id: Some("Client".into()),
            ..Default::default()
        })
        .await?;
    let (Some(mut client_id), Some(request_id), Some(url)) = (begin.client_id, begin.request_id, begin.challenge_url) else {
        return Err(Error::Steam("Steam did not start a QR sign-in".into()));
    };
    let interval = Duration::from_secs_f32(begin.interval.unwrap_or(5.0).clamp(0.0, 30.0));
    on_challenge(&url);
    loop {
        let status = transport
            .poll(CAuthentication_PollAuthSessionStatus_Request {
                client_id: Some(client_id),
                request_id: Some(request_id.clone()),
                ..Default::default()
            })
            .await?;
        if let Some(id) = status.new_client_id {
            client_id = id;
        }
        if let Some(url) = status.new_challenge_url.as_deref().filter(|url| !url.is_empty()) {
            on_challenge(url);
        }
        if let (Some(account_name), Some(refresh_token)) = (status.account_name, status.refresh_token)
            && !refresh_token.is_empty()
        {
            return Ok(SteamLogin { account_name, refresh_token });
        }
        tokio::time::sleep(interval).await;
    }
}

/// Dark-module matrix of `text` as a QR code: `(width, modules)` row-major, `true` = dark.
pub fn qr_modules(text: &str) -> Result<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::new(text.as_bytes()).map_err(|error| Error::Steam(format!("QR code: {error}")))?;
    let modules = code.to_colors().into_iter().map(|color| color == qrcode::Color::Dark).collect();
    Ok((code.width(), modules))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;

    use super::*;

    struct Fake {
        polls: RefCell<VecDeque<CAuthentication_PollAuthSessionStatus_Response>>,
        seen_client_ids: RefCell<Vec<u64>>,
    }

    impl AuthTransport for Fake {
        async fn begin_qr(
            &self,
            request: CAuthentication_BeginAuthSessionViaQR_Request,
        ) -> Result<CAuthentication_BeginAuthSessionViaQR_Response> {
            assert_eq!(
                request.platform_type.map(|kind| kind.enum_value_or_default()),
                Some(EAuthTokenPlatformType::k_EAuthTokenPlatformType_SteamClient)
            );
            Ok(CAuthentication_BeginAuthSessionViaQR_Response {
                client_id: Some(7),
                request_id: Some(vec![1, 2]),
                challenge_url: Some("https://s.team/q/1/first".into()),
                interval: Some(0.0),
                ..Default::default()
            })
        }

        async fn poll(
            &self,
            request: CAuthentication_PollAuthSessionStatus_Request,
        ) -> Result<CAuthentication_PollAuthSessionStatus_Response> {
            assert_eq!(request.request_id.as_deref(), Some(&[1u8, 2][..]));
            self.seen_client_ids.borrow_mut().push(request.client_id.unwrap());
            self.polls.borrow_mut().pop_front().ok_or_else(|| Error::Steam("expired".into()))
        }
    }

    fn fake(polls: Vec<CAuthentication_PollAuthSessionStatus_Response>) -> Fake {
        Fake { polls: RefCell::new(polls.into()), seen_client_ids: RefCell::default() }
    }

    #[tokio::test]
    async fn qr_login_follows_rotated_challenges_until_tokens_arrive() {
        let transport = fake(vec![
            Default::default(),
            CAuthentication_PollAuthSessionStatus_Response {
                new_client_id: Some(8),
                new_challenge_url: Some("https://s.team/q/1/second".into()),
                ..Default::default()
            },
            CAuthentication_PollAuthSessionStatus_Response { had_remote_interaction: Some(true), ..Default::default() },
            CAuthentication_PollAuthSessionStatus_Response {
                account_name: Some("someone".into()),
                refresh_token: Some("secret-refresh".into()),
                access_token: Some("secret-access".into()),
                ..Default::default()
            },
        ]);
        let mut challenges = Vec::new();
        let login = qr_login(&transport, |url| challenges.push(url.to_owned())).await.unwrap();
        assert_eq!(challenges, ["https://s.team/q/1/first", "https://s.team/q/1/second"]);
        assert_eq!(*transport.seen_client_ids.borrow(), [7, 7, 8, 8], "a new client id is used from the next poll");
        assert_eq!(login.account_name(), "someone");
        assert_eq!(login.refresh_token, "secret-refresh");
        assert!(!format!("{login:?}").contains("secret"), "Debug never prints a token");
    }
}
