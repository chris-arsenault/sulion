use std::sync::Arc;

use axum::{
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use serde_json::json;

use crate::{
    auth::{self, AuthState},
    AppState,
};

mod tools;

const RESOURCE_METADATA: &str = "/.well-known/oauth-protected-resource";
const RESOURCE_METADATA_MCP: &str = "/.well-known/oauth-protected-resource/mcp";
const OAUTH_SCOPES: [&str; 3] = ["openid", "profile", "email"];

/// Chat agents connect with only the plan MCP address. Its protected resource metadata names
/// `authorization_server` (ahara-auth's shared OAuth discovery issuer when configured, otherwise
/// the Cognito pool issuer) while JWT validation checks Cognito directly.
struct Connector {
    auth: Arc<AuthState>,
    authorization_server: String,
    resource: reqwest::Url,
    owner: String,
}

pub(super) fn router(state: &Arc<AppState>) -> Router<Arc<AppState>> {
    match Connector::from_env(state) {
        Ok(Some(connector)) => connected_router(state.clone(), Arc::new(connector)),
        Ok(None) => Router::new(),
        Err(error) => {
            tracing::error!(%error, "plan MCP endpoint disabled");
            Router::new()
        }
    }
}

#[cfg(feature = "integration-tests")]
pub fn test_plan_mcp_router(state: Arc<AppState>, auth: Arc<AuthState>) -> Router {
    let authorization_server = auth.issuer_url().to_owned();
    connected_router(
        state.clone(),
        Arc::new(Connector {
            auth,
            authorization_server,
            resource: "https://sulion.test/mcp".parse().unwrap(),
            owner: "fixture-owner".to_owned(),
        }),
    )
    .with_state(state)
}

impl Connector {
    fn from_env(state: &AppState) -> anyhow::Result<Option<Self>> {
        use crate::config::env_optional;

        if env_optional("SULION_PLAN_MCP_URL").is_none() {
            return Ok(None);
        }
        let resource = https_url("SULION_PLAN_MCP_URL", "/mcp")?;
        let owner = env_optional("SULION_PLAN_MCP_OWNER")
            .ok_or_else(|| anyhow::anyhow!("SULION_PLAN_MCP_OWNER must name the Cognito owner"))?;
        let auth = state
            .auth
            .clone()
            .ok_or_else(|| anyhow::anyhow!("plan MCP requires configured OAuth validation"))?;
        let authorization_server = match env_optional("SULION_PLAN_MCP_AUTH_SERVER") {
            Some(value) => {
                let url = reqwest::Url::parse(&value)?;
                anyhow::ensure!(
                    url.scheme() == "https" && url.query().is_none() && url.fragment().is_none(),
                    "invalid HTTPS address for SULION_PLAN_MCP_AUTH_SERVER"
                );
                value.trim_end_matches('/').to_owned()
            }
            None => auth.issuer_url().to_owned(),
        };
        Ok(Some(Self {
            auth,
            authorization_server,
            resource,
            owner,
        }))
    }
}

fn https_url(key: &str, path: &str) -> anyhow::Result<reqwest::Url> {
    let value =
        crate::config::env_optional(key).ok_or_else(|| anyhow::anyhow!("{key} must be set"))?;
    let url = reqwest::Url::parse(&value)?;
    anyhow::ensure!(
        url.scheme() == "https"
            && url.path() == path
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "invalid HTTPS address for {key}"
    );
    Ok(url)
}

fn connected_router(state: Arc<AppState>, connector: Arc<Connector>) -> Router<Arc<AppState>> {
    let host = connector
        .resource
        .host_str()
        .expect("HTTPS resource has a host");
    let host = match connector.resource.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_owned(),
    };
    let browser_url = connector.resource.join("/").expect("same HTTPS origin");
    let service = StreamableHttpService::new(
        move || Ok(tools::PlanTools::new(state.clone(), browser_url.clone())),
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default()
            .with_max_request_body_bytes(256 * 1024)
            .with_legacy_session_mode(false)
            .with_json_response(true)
            .with_allowed_hosts([host])
            .enforce_origin_validation(),
    );
    let metadata = json!({
        "resource": connector.resource.as_str(),
        "authorization_servers": [connector.authorization_server.as_str()],
        "bearer_methods_supported": ["header"],
        "scopes_supported": OAUTH_SCOPES,
    });
    let metadata_mcp = metadata.clone();
    Router::new()
        .route_service("/mcp", service)
        .route_layer(middleware::from_fn_with_state(connector, authenticate))
        .route(
            RESOURCE_METADATA,
            get(move || async move { Json(metadata) }),
        )
        .route(
            RESOURCE_METADATA_MCP,
            get(move || async move { Json(metadata_mcp) }),
        )
}

async fn authenticate(
    State(connector): State<Arc<Connector>>,
    mut request: Request,
    next: Next,
) -> Response {
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let Some(token) = token else {
        return challenge(&connector);
    };
    let user = match connector
        .auth
        .validate_plan_connector(token, connector.resource.as_str())
        .await
    {
        Ok(user) => user,
        Err(error) => {
            let response = auth::authentication_error_response(&error);
            return if response.status() == StatusCode::UNAUTHORIZED {
                challenge(&connector)
            } else {
                response
            };
        }
    };
    if user.sub != connector.owner && user.username.as_deref() != Some(connector.owner.as_str()) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Err(error) = user.check_authority().await {
        let response = auth::authentication_error_response(&error);
        return if response.status() == StatusCode::UNAUTHORIZED {
            challenge(&connector)
        } else {
            response
        };
    }
    request.extensions_mut().insert(user);
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn challenge(connector: &Connector) -> Response {
    let mut response = StatusCode::UNAUTHORIZED.into_response();
    let metadata = connector
        .resource
        .join(RESOURCE_METADATA)
        .expect("same HTTPS origin");
    if let Ok(value) = HeaderValue::from_str(&format!("Bearer resource_metadata=\"{metadata}\"")) {
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, value);
    }
    response
}
