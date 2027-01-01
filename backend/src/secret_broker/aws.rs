//! A managed bundle has a fixed account and role. Only the broker can open
//! its SSO session. The environment map contains unrelated user settings.
use super::*;
use chrono::{DateTime, Utc};
use provider::{Client, Credentials, Provider, Tokens};
mod login;
mod provider;
pub(super) use login::{routes, Logins};

pub(super) const KEYS: [&str; 3] = [
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
];

fn now() -> i64 {
    Utc::now().timestamp()
}

fn expired() -> BrokerError {
    BrokerError::bad_request("AWS sign-in expired. Start again.")
}

fn sign_in_required() -> BrokerError {
    BrokerError::forbidden("AWS session or role unavailable. Reauthenticate in Secrets.")
}

fn changed() -> BrokerError {
    BrokerError {
        status: StatusCode::CONFLICT,
        message: "Secret changed. Reload Secrets and try again.".into(),
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct Role {
    account_id: String,
    account_name: String,
    role_name: String,
}

#[derive(Serialize, Deserialize)]
struct Session {
    client: Client,
    tokens: Tokens,
    credentials: Credentials,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Bundle {
    start_url: String,
    region: String,
    role: Role,
    session: Option<Session>,
    pub disconnected: bool,
    pub env: HashMap<String, String>,
}

#[derive(Serialize)]
pub(super) struct Metadata {
    region: String,
    #[serde(flatten)]
    role: Role,
    status: &'static str,
    credentials_expire_at: Option<i64>,
}

impl Bundle {
    pub fn metadata(&self) -> Metadata {
        let status = match &self.session {
            _ if self.disconnected => "disconnected",
            None => "reauthenticate",
            Some(s)
                if s.credentials.expires <= now()
                    && s.tokens.expires <= now()
                    && (s.tokens.refresh.is_none() || s.client.expires <= now()) =>
            {
                "reauthenticate"
            }
            Some(s) if s.credentials.expires <= now() => "renew_on_use",
            Some(_) => "connected",
        };
        Metadata {
            region: self.region.clone(),
            role: self.role.clone(),
            status,
            credentials_expire_at: self.session.as_ref().map(|s| s.credentials.expires),
        }
    }

    pub fn credentials(&self) -> Option<HashMap<String, String>> {
        let c = &self.session.as_ref()?.credentials;
        if c.expires <= now() + 300 {
            return None;
        }
        Some(
            KEYS.into_iter()
                .map(str::to_owned)
                .zip([c.access_key.clone(), c.secret_key.clone(), c.token.clone()])
                .collect(),
        )
    }

    async fn renew(&mut self, state: &BrokerState) -> Result<(), BrokerError> {
        let session = self.session.as_mut().ok_or_else(sign_in_required)?;
        let provider = Provider::new(&self.region, state);
        if session.tokens.expires <= now() + 30 {
            provider
                .refresh(&session.client, &mut session.tokens)
                .await?;
        }
        session.credentials = provider.credentials(&session.tokens, &self.role).await?;
        Ok(())
    }
}

// Serialize refreshes per secret. A second caller reuses the first caller's
// result. Persist rotated refresh tokens even if fetching the role fails.
pub(super) async fn refresh(
    state: &BrokerState,
    id: &str,
    version: DateTime<Utc>,
) -> Result<(), BrokerError> {
    let mut tx = state.pool.begin().await?;
    let row = sqlx::query("SELECT ciphertext, nonce FROM secret_broker.secrets WHERE id=$1 AND updated_at=$2 FOR UPDATE")
        .bind(id).bind(version).fetch_optional(&mut *tx).await?.ok_or_else(changed)?;
    let Payload::Aws(mut bundle) = state.crypto.open(&row)? else {
        return Err(changed());
    };
    if bundle.credentials().is_some() {
        return Ok(());
    }
    let mut result = bundle.renew(state).await;
    if result
        .as_ref()
        .is_err_and(|e| e.status == StatusCode::FORBIDDEN)
    {
        bundle.session = None;
        result = Err(BrokerError::forbidden(format!(
            "AWS sign-in required for {id}. Open Secrets and reauthenticate."
        )));
    }
    let (ciphertext, nonce) = state.crypto.encrypt(&Payload::Aws(bundle))?;
    sqlx::query("UPDATE secret_broker.secrets SET ciphertext=$2, nonce=$3 WHERE id=$1")
        .bind(id)
        .bind(ciphertext)
        .bind(nonce)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    result
}

async fn disconnect(
    State(state): State<Arc<BrokerState>>,
    Path(id): Path<String>,
) -> Result<StatusCode, BrokerError> {
    let mut tx = state.pool.begin().await?;
    let row =
        sqlx::query("SELECT ciphertext, nonce FROM secret_broker.secrets WHERE id=$1 FOR UPDATE")
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(changed)?;
    let Payload::Aws(mut bundle) = state.crypto.open(&row)? else {
        return Err(changed());
    };
    bundle.session = None;
    bundle.disconnected = true;
    let (ciphertext, nonce) = state.crypto.encrypt(&Payload::Aws(bundle))?;
    sqlx::query("UPDATE secret_broker.secrets SET ciphertext=$2, nonce=$3, updated_at=clock_timestamp() WHERE id=$1")
        .bind(&id).bind(ciphertext).bind(nonce).execute(&mut *tx).await?;
    sqlx::query("UPDATE secret_broker.grants SET revoked_at=NOW() WHERE secret_id=$1 AND revoked_at IS NULL")
        .bind(&id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
