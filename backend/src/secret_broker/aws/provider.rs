//! IAM Identity Center public client. Never inherit the broker host's AWS identity.
use super::*;
use aws_config::{retry::RetryConfig, timeout::TimeoutConfig, Region};
use aws_sdk_ssooidc::operation::create_token::CreateTokenOutput;
use std::time::Duration;

const DEVICE: &str = "urn:ietf:params:oauth:grant-type:device_code";

pub(super) struct Provider {
    oidc: aws_sdk_ssooidc::Client,
    portal: aws_sdk_sso::Client,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Client {
    id: String,
    secret: String,
    pub expires: i64,
}

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Tokens {
    access: String,
    pub refresh: Option<String>,
    pub expires: i64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Credentials {
    pub expires: i64,
    pub access_key: String,
    pub secret_key: String,
    pub token: String,
}

#[derive(Serialize, Clone)]
pub(super) struct Account {
    pub id: String,
    pub name: String,
}

pub(super) struct Device {
    pub code: String,
    pub url: String,
    pub user_code: String,
    pub interval: u64,
    pub lifetime: u64,
}

pub(super) enum Poll {
    Waiting,
    SlowDown,
    Ready(Tokens),
}

fn unavailable() -> BrokerError {
    BrokerError {
        status: StatusCode::BAD_GATEWAY,
        message: "AWS IAM Identity Center request failed. Check the SSO region and try again."
            .into(),
    }
}

fn required(value: Option<String>) -> Result<String, BrokerError> {
    value.filter(|s| !s.is_empty()).ok_or_else(unavailable)
}

impl Tokens {
    fn from_output(output: CreateTokenOutput) -> Result<Self, BrokerError> {
        if output.expires_in <= 0 {
            return Err(unavailable());
        }
        Ok(Self {
            access: required(output.access_token)?,
            refresh: output.refresh_token.filter(|s| !s.is_empty()),
            expires: now() + i64::from(output.expires_in),
        })
    }
}

impl Provider {
    pub fn new(region: &str, state: &BrokerState) -> Self {
        let mut config = aws_config::SdkConfig::builder()
            .region(Region::new(region.to_owned()))
            .retry_config(RetryConfig::disabled())
            .timeout_config(
                TimeoutConfig::builder()
                    .operation_timeout(Duration::from_secs(10))
                    .build(),
            );
        config.set_endpoint_url(state.aws.test_endpoint());
        let config = config.build();
        Self {
            oidc: aws_sdk_ssooidc::Client::from_conf(
                aws_sdk_ssooidc::config::Builder::from(&config)
                    .behavior_version_latest()
                    .build(),
            ),
            portal: aws_sdk_sso::Client::from_conf(
                aws_sdk_sso::config::Builder::from(&config)
                    .behavior_version_latest()
                    .build(),
            ),
        }
    }

    pub async fn begin(&self, start_url: &str) -> Result<(Client, Device), BrokerError> {
        let registered = self
            .oidc
            .register_client()
            .client_name("Sulion")
            .client_type("public")
            .scopes("sso:account:access")
            .grant_types(DEVICE)
            .grant_types("refresh_token")
            .send()
            .await
            .map_err(|_| unavailable())?;
        let client = Client {
            id: required(registered.client_id)?,
            secret: required(registered.client_secret)?,
            expires: registered.client_secret_expires_at,
        };
        let device = self.oidc.start_device_authorization()
            .client_id(&client.id).client_secret(&client.secret).start_url(start_url)
            .send().await.map_err(|e| {
                if e.as_service_error().is_some_and(|e| e.is_invalid_request_exception()) {
                    BrokerError::bad_request("AWS rejected the SSO start URL. Check the region and try your AWS access portal URL.")
                } else { unavailable() }
            })?;
        let url = required(device.verification_uri_complete)?;
        if !url::Url::parse(&url).is_ok_and(|u| u.scheme() == "https") || device.expires_in <= 0 {
            return Err(unavailable());
        }
        Ok((
            client,
            Device {
                code: required(device.device_code)?,
                url,
                user_code: required(device.user_code)?,
                interval: if device.interval > 0 {
                    device.interval as u64
                } else {
                    5
                },
                lifetime: device.expires_in as u64,
            },
        ))
    }

    pub async fn poll(&self, client: &Client, code: &str) -> Result<Poll, BrokerError> {
        match self
            .oidc
            .create_token()
            .client_id(&client.id)
            .client_secret(&client.secret)
            .grant_type(DEVICE)
            .device_code(code)
            .send()
            .await
        {
            Ok(output) => Ok(Poll::Ready(Tokens::from_output(output)?)),
            Err(err) => match err.as_service_error() {
                Some(e) if e.is_authorization_pending_exception() => Ok(Poll::Waiting),
                Some(e) if e.is_slow_down_exception() => Ok(Poll::SlowDown),
                Some(e) if e.is_access_denied_exception() => {
                    Err(BrokerError::forbidden("AWS sign-in was declined."))
                }
                Some(e) if e.is_expired_token_exception() => Err(expired()),
                _ => Err(unavailable()),
            },
        }
    }

    pub async fn refresh(&self, client: &Client, tokens: &mut Tokens) -> Result<(), BrokerError> {
        let refresh = tokens.refresh.as_ref().ok_or_else(sign_in_required)?;
        if client.expires <= now() {
            return Err(sign_in_required());
        }
        let output = self
            .oidc
            .create_token()
            .client_id(&client.id)
            .client_secret(&client.secret)
            .grant_type("refresh_token")
            .refresh_token(refresh)
            .send()
            .await
            .map_err(|err| match err.as_service_error() {
                Some(e)
                    if e.is_invalid_grant_exception()
                        || e.is_expired_token_exception()
                        || e.is_invalid_client_exception()
                        || e.is_unauthorized_client_exception()
                        || e.is_access_denied_exception() =>
                {
                    sign_in_required()
                }
                _ => unavailable(),
            })?;
        let mut updated = Tokens::from_output(output)?;
        updated.refresh = updated.refresh.or_else(|| tokens.refresh.take());
        *tokens = updated;
        Ok(())
    }

    pub async fn accounts(&self, tokens: &Tokens) -> Result<Vec<Account>, BrokerError> {
        let mut accounts = Vec::new();
        let mut pages = self
            .portal
            .list_accounts()
            .access_token(&tokens.access)
            .into_paginator()
            .send();
        while let Some(page) = pages.next().await {
            for item in page
                .map_err(|_| unavailable())?
                .account_list
                .unwrap_or_default()
            {
                accounts.push(Account {
                    id: required(item.account_id)?,
                    name: item.account_name.unwrap_or_default(),
                });
            }
        }
        Ok(accounts)
    }

    pub async fn roles(&self, tokens: &Tokens, account: &str) -> Result<Vec<String>, BrokerError> {
        let mut roles = Vec::new();
        let mut pages = self
            .portal
            .list_account_roles()
            .account_id(account)
            .access_token(&tokens.access)
            .into_paginator()
            .send();
        while let Some(page) = pages.next().await {
            for item in page
                .map_err(|_| unavailable())?
                .role_list
                .unwrap_or_default()
            {
                roles.push(required(item.role_name)?);
            }
        }
        Ok(roles)
    }

    pub async fn credentials(
        &self,
        tokens: &Tokens,
        role: &Role,
    ) -> Result<Credentials, BrokerError> {
        let result = self
            .portal
            .get_role_credentials()
            .access_token(&tokens.access)
            .account_id(&role.account_id)
            .role_name(&role.role_name)
            .send()
            .await
            .map_err(|err| match err.as_service_error() {
                Some(e) if e.is_unauthorized_exception() || e.is_resource_not_found_exception() => {
                    sign_in_required()
                }
                _ => unavailable(),
            })?
            .role_credentials
            .ok_or_else(unavailable)?;
        if result.expiration / 1000 <= now() {
            return Err(unavailable());
        }
        Ok(Credentials {
            expires: result.expiration / 1000,
            access_key: required(result.access_key_id)?,
            secret_key: required(result.secret_access_key)?,
            token: required(result.session_token)?,
        })
    }
}
