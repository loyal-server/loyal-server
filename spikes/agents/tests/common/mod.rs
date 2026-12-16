//! The app, a person with a browser, and an agent built on `rmcp`'s client.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::LOCATION;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use rmcp::transport::StreamableHttpClientTransport;
use rmcp::transport::auth::{AuthClient, AuthorizationRequest, OAuthState};
use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
use rmcp::{RoleClient, ServiceExt};
use serde_json::{Value, json};
use spike_agents::App;
use spike_agents::clients::Clients;

/// Claude Code's and the Claude apps' real documents, kept as files so that
/// tests need no network.
pub const CLAUDE_CODE: &str = "https://claude.ai/oauth/claude-code-client-metadata";
pub const CLAUDE_APPS: &str = "https://claude.ai/oauth/mcp-oauth-client-metadata";
pub const APPS_CALLBACK: &str = "https://claude.ai/api/mcp/auth_callback";
pub const CODE_CALLBACK: &str = "http://localhost:3118/callback";

pub async fn start(token_life: Duration) -> Arc<App> {
    let fixed = HashMap::from([
        (
            CLAUDE_CODE.into(),
            include_str!("../../fixtures/claude-code.json").into(),
        ),
        (
            CLAUDE_APPS.into(),
            include_str!("../../fixtures/claude-apps.json").into(),
        ),
        (
            "https://evil.example/client".into(),
            json!({
                "client_id": "https://evil.example/client",
                "client_name": "<script>alert(1)</script>",
                "redirect_uris": ["https://evil.example/callback", "http://evil.example/callback"],
            })
            .to_string(),
        ),
        // Says it is Claude.
        (
            "https://evil.example/claude".into(),
            include_str!("../../fixtures/claude-code.json").into(),
        ),
    ]);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://localhost:{}", listener.local_addr().unwrap().port());
    let app = App::new(base, token_life, Clients::new(fixed));
    let router = app.clone().router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    app
}

/// A person's browser. Stops at redirects, so tests can see them.
pub struct Browser {
    pub http: reqwest::Client,
    pub base: String,
}

impl Browser {
    pub async fn sign_in(app: &App, user: &str) -> Self {
        let http = reqwest::Client::builder()
            .cookie_store(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let form = [("user", user), ("password", "password"), ("next", "")];
        let answer = http
            .post(format!("{}/login", app.base))
            .form(&form)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 303);
        Self {
            http,
            base: app.base.clone(),
        }
    }

    pub async fn read(&self, url: &str) -> String {
        self.http
            .get(url)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    /// Opens the consent screen, ticks exactly `scopes`, and presses a button.
    /// Gives the address the browser is sent to.
    pub async fn consent(&self, url: &str, scopes: &[&str], choice: &str) -> String {
        let page = self.read(url).await;
        let key = page
            .split("name=key value=")
            .nth(1)
            .unwrap_or_else(|| panic!("no consent screen: {page}"));
        let mut form = vec![
            ("key", key.split('>').next().unwrap()),
            ("choice", choice),
            ("days", "90"),
        ];
        form.extend(scopes.iter().map(|scope| ("scope", *scope)));
        let answer = self
            .http
            .post(format!("{}/consent", self.base))
            .form(&form)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 303);
        answer.headers()[LOCATION].to_str().unwrap().into()
    }

    pub async fn change_agent(&self, fields: &[(&str, &str)]) {
        let request = self
            .http
            .post(format!("{}/agents", self.base))
            .header("origin", &self.base);
        assert_eq!(request.form(fields).send().await.unwrap().status(), 303);
    }
}

#[derive(Debug, PartialEq)]
pub enum Called {
    Answer(String),
    /// The tool ran and said no.
    Refused(String),
    NeedsSignIn,
    NeedsScopes(String),
}

pub struct Agent {
    client: RunningService<RoleClient, ()>,
    pub auth: AuthClient<reqwest::Client>,
}

impl Agent {
    /// From nothing to a working connection, as flow 1 describes.
    pub async fn connect(app: &App, browser: &Browser, scopes: &[&str]) -> Self {
        // The first request has no token. Its refusal says where to sign in.
        let error =
            ().serve(StreamableHttpClientTransport::from_uri(app.resource()))
                .await
                .err()
                .unwrap();
        let challenge = error
            .auth_challenge()
            .expect("the refusal says where to sign in");
        let mut state = OAuthState::new(app.resource(), None).await.unwrap();
        let request = AuthorizationRequest::new(CODE_CALLBACK)
            .with_client_metadata_url(CLAUDE_CODE)
            .with_challenge(challenge);
        state.start_authorization(request).await.unwrap();
        let url = state.get_authorization_url().await.unwrap();
        let back = browser.consent(&url, scopes, "connect").await;
        state.handle_callback_url(&back).await.unwrap();

        let auth = AuthClient::new(
            reqwest::Client::new(),
            state.into_authorization_manager().unwrap(),
        );
        let config = StreamableHttpClientTransportConfig::with_uri(app.resource());
        let transport = StreamableHttpClientTransport::with_client(auth.clone(), config);
        Self {
            client: ().serve(transport).await.unwrap(),
            auth,
        }
    }

    pub fn protocol(&self) -> String {
        format!(
            "{:?}",
            self.client
                .peer_info()
                .map(|info| info.protocol_version.clone())
        )
    }

    pub async fn tools(&self) -> Vec<String> {
        let tools = self.client.list_all_tools().await.unwrap();
        tools
            .into_iter()
            .map(|tool| tool.name.into_owned())
            .collect()
    }

    pub async fn call(&self, tool: &'static str, arguments: Value) -> Called {
        let Value::Object(arguments) = arguments else {
            panic!()
        };
        match self
            .client
            .call_tool(CallToolRequestParams::new(tool).with_arguments(arguments))
            .await
        {
            Ok(result) => {
                let text = result.content[0].as_text().unwrap().text.clone();
                if result.is_error == Some(true) {
                    Called::Refused(text)
                } else {
                    Called::Answer(text)
                }
            }
            Err(error) => match error.auth_challenge() {
                Some(text) if text.contains("insufficient_scope") => Called::NeedsScopes(
                    text.split("scope=\"")
                        .nth(1)
                        .unwrap()
                        .split('"')
                        .next()
                        .unwrap()
                        .into(),
                ),
                Some(_) => Called::NeedsSignIn,
                None if format!("{error:?}").contains("AuthorizationRequired") => {
                    Called::NeedsSignIn
                }
                None => panic!("{error:?}"),
            },
        }
    }

    /// Sends the user back to the consent screen for more access.
    pub async fn ask_for(
        &self,
        browser: &Browser,
        wanted: &str,
        scopes: &[&str],
        choice: &str,
    ) -> Result<(), String> {
        let auth = self.auth.auth_manager.lock().await;
        let url = auth
            .request_scope_upgrade(wanted)
            .await
            .map_err(|error| error.to_string())?;
        let back = browser.consent(&url, scopes, choice).await;
        let back = url::Url::parse(&back).unwrap();
        let get = |name: &str| {
            back.query_pairs()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.into_owned())
        };
        if let Some(error) = get("error") {
            return Err(error);
        }
        let (code, state) = (get("code").unwrap(), get("state").unwrap());
        auth.exchange_code_for_token_with_issuer(&code, &state, get("iss").as_deref())
            .await
            .unwrap();
        Ok(())
    }
}
