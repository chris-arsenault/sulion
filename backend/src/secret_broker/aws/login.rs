use super::*;
use provider::{Account, Poll};
use std::time::Duration;
use tokio::{sync::Mutex, time::Instant};

pub(in crate::secret_broker) fn routes() -> Router<Arc<BrokerState>> {
    Router::new()
        .route("/v1/aws/start", post(start))
        .route("/v1/aws/poll", post(poll))
        .route("/v1/aws/roles", post(roles))
        .route("/v1/aws/finish", post(finish))
        .route("/v1/aws/cancel", post(cancel))
        .route("/v1/aws/:id/disconnect", post(disconnect))
}

type AttemptKey = (String, Uuid);
type PendingLogin = Arc<Mutex<Login>>;

#[derive(Default)]
pub(in crate::secret_broker) struct Logins {
    attempts: Mutex<HashMap<AttemptKey, PendingLogin>>,
    #[cfg(feature = "integration-tests")]
    endpoint: Option<String>,
}

#[cfg(feature = "integration-tests")]
impl BrokerState {
    pub fn with_aws_fixture(&self, addr: SocketAddr) -> Arc<Self> {
        assert!(addr.ip().is_loopback());
        Arc::new(Self {
            aws: Arc::new(Logins {
                endpoint: Some(format!("http://{addr}")),
                ..Default::default()
            }),
            ..self.clone()
        })
    }
}

impl Logins {
    pub(super) fn test_endpoint(&self) -> Option<String> {
        #[cfg(feature = "integration-tests")]
        return self.endpoint.clone();
        #[cfg(not(feature = "integration-tests"))]
        None
    }

    async fn get(
        &self,
        user: &AuthenticatedUser,
        attempt: Uuid,
    ) -> Result<tokio::sync::OwnedMutexGuard<Login>, BrokerError> {
        let entry = self
            .attempts
            .lock()
            .await
            .get(&(user.sub.clone(), attempt))
            .cloned()
            .ok_or_else(expired)?;
        let login = entry.lock_owned().await;
        if Instant::now() >= login.deadline {
            return Err(expired());
        }
        Ok(login)
    }
}

struct Login {
    key: AttemptKey,
    id: String,
    version: Option<DateTime<Utc>>,
    start_url: String,
    region: String,
    role: Option<Role>,
    client: Client,
    provider: Provider,
    code: String,
    interval: u64,
    next: Instant,
    deadline: Instant,
    tokens: Option<Tokens>,
    accounts: Vec<Account>,
}

#[derive(Deserialize)]
struct Start {
    id: String,
    #[serde(default)]
    start_url: String,
    #[serde(default)]
    region: String,
    // Omitted for a new bundle. Never overwrite a secret created in another tab.
    updated_at: Option<DateTime<Utc>>,
}

#[derive(Serialize)]
struct Challenge {
    attempt: Uuid,
    url: String,
    user_code: String,
    interval: u64,
    expires_in: u64,
}

fn validate(start_url: &str, region: &str) -> Result<(), BrokerError> {
    // Only the SDK builds request destinations. The start URL goes in the body.
    if !url::Url::parse(start_url).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
    }) {
        return Err(BrokerError::bad_request(
            "Enter the HTTPS SSO start URL from AWS Access keys.",
        ));
    }
    if region.is_empty()
        || region.len() > 40
        || !region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || !region.ends_with(|c: char| c.is_ascii_digit())
    {
        return Err(BrokerError::bad_request(
            "Enter an AWS SSO region such as us-east-1.",
        ));
    }
    Ok(())
}

async fn start(
    State(state): State<Arc<BrokerState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(mut input): Json<Start>,
) -> Result<Json<Challenge>, BrokerError> {
    validate_secret_id(&input.id)?;
    let row =
        sqlx::query("SELECT ciphertext, nonce, updated_at FROM secret_broker.secrets WHERE id=$1")
            .bind(&input.id)
            .fetch_optional(&state.pool)
            .await?;
    if row
        .as_ref()
        .map(|row| row.get::<DateTime<Utc>, _>("updated_at"))
        != input.updated_at
    {
        return Err(BrokerError::bad_request(
            "This secret ID is in use or has changed. Select it in Secrets or use another ID.",
        ));
    }
    let mut role = None;
    if let Some(row) = row {
        match state.crypto.open(&row)? {
            Payload::Aws(bundle) => {
                input.start_url = bundle.start_url;
                input.region = bundle.region;
                role = Some(bundle.role);
            }
            Payload::Static(env) if !KEYS.iter().all(|k| env.contains_key(*k)) => {
                return Err(BrokerError::bad_request(
                    "Select an AWS temporary credential bundle.",
                ))
            }
            _ => {}
        }
    }
    validate(&input.start_url, &input.region)?;
    let provider = Provider::new(&input.region, &state);
    let (client, device) = provider.begin(&input.start_url).await?;
    let attempt = Uuid::new_v4();
    let key = (user.sub, attempt);
    let deadline = Instant::now() + Duration::from_secs(device.lifetime);
    let login = Login {
        key: key.clone(),
        id: input.id,
        version: input.updated_at,
        start_url: input.start_url,
        region: input.region,
        role,
        client,
        provider,
        code: device.code,
        interval: device.interval,
        next: Instant::now() + Duration::from_secs(device.interval),
        deadline,
        tokens: None,
        accounts: vec![],
    };
    let logins = state.aws.clone();
    logins
        .attempts
        .lock()
        .await
        .insert(key.clone(), Arc::new(Mutex::new(login)));
    tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        logins.attempts.lock().await.remove(&key);
    });
    Ok(Json(Challenge {
        attempt,
        url: device.url,
        user_code: device.user_code,
        interval: device.interval,
        expires_in: device.lifetime,
    }))
}

#[derive(Deserialize)]
struct Attempt {
    attempt: Uuid,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Progress {
    Pending { interval: u64 },
    Select { accounts: Vec<Account> },
    Reauthenticated,
}

async fn poll(
    State(state): State<Arc<BrokerState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<Attempt>,
) -> Result<Json<Progress>, BrokerError> {
    let mut login = state.aws.get(&user, input.attempt).await?;
    if login.tokens.is_none() {
        if Instant::now() >= login.next {
            match login.provider.poll(&login.client, &login.code).await? {
                Poll::Waiting => (),
                Poll::SlowDown => login.interval += 5,
                Poll::Ready(tokens) => login.tokens = Some(tokens),
            }
            login.next = Instant::now() + Duration::from_secs(login.interval);
        }
        if login.tokens.is_none() {
            return Ok(Json(Progress::Pending {
                interval: login.interval,
            }));
        }
    }
    if let Some(role) = login.role.clone() {
        login.save(&state, role).await?;
        return Ok(Json(Progress::Reauthenticated));
    }
    login.accounts = login.provider.accounts(login.authorized()?).await?;
    Ok(Json(Progress::Select {
        accounts: login.accounts.clone(),
    }))
}

#[derive(Deserialize)]
struct Selection {
    attempt: Uuid,
    account_id: String,
    #[serde(default)]
    role_name: String,
}

async fn roles(
    State(state): State<Arc<BrokerState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<Selection>,
) -> Result<Json<Vec<String>>, BrokerError> {
    let login = state.aws.get(&user, input.attempt).await?;
    login.account(&input.account_id)?;
    Ok(Json(
        login
            .provider
            .roles(login.authorized()?, &input.account_id)
            .await?,
    ))
}

async fn finish(
    State(state): State<Arc<BrokerState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<Selection>,
) -> Result<StatusCode, BrokerError> {
    let mut login = state.aws.get(&user, input.attempt).await?;
    let account = login.account(&input.account_id)?;
    let role = Role {
        account_id: account.id.clone(),
        account_name: account.name.clone(),
        role_name: input.role_name,
    };
    login.save(&state, role).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn cancel(
    State(state): State<Arc<BrokerState>>,
    Extension(user): Extension<AuthenticatedUser>,
    Json(input): Json<Attempt>,
) -> StatusCode {
    state
        .aws
        .attempts
        .lock()
        .await
        .remove(&(user.sub, input.attempt));
    StatusCode::NO_CONTENT
}

impl Login {
    fn authorized(&self) -> Result<&Tokens, BrokerError> {
        self.tokens.as_ref().ok_or_else(expired)
    }

    fn account(&self, id: &str) -> Result<&Account, BrokerError> {
        self.accounts
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| BrokerError::bad_request("Choose an assigned AWS account."))
    }

    async fn save(&mut self, state: &BrokerState, role: Role) -> Result<(), BrokerError> {
        // AWS verifies the role assignment before we commit the connection.
        let tokens = self.authorized()?;
        let credentials = self.provider.credentials(tokens, &role).await?;
        let mut tx = state.pool.begin().await?;
        let mut env = HashMap::new();
        if let Some(version) = self.version {
            let row = sqlx::query("SELECT ciphertext, nonce FROM secret_broker.secrets WHERE id=$1 AND updated_at=$2 FOR UPDATE")
                .bind(&self.id).bind(version).fetch_optional(&mut *tx).await?.ok_or_else(changed)?;
            env = state.crypto.open(&row)?.into_env();
            for key in KEYS {
                env.remove(key);
            }
        }
        let bundle = Bundle {
            region: self.region.clone(),
            start_url: self.start_url.clone(),
            role,
            disconnected: false,
            env,
            session: Some(Session {
                client: self.client.clone(),
                tokens: tokens.clone(),
                credentials,
            }),
        };
        let (ciphertext, nonce) = state.crypto.encrypt(&Payload::Aws(Box::new(bundle)))?;
        let query = if self.version.is_some() {
            "UPDATE secret_broker.secrets SET ciphertext=$2, nonce=$3, updated_at=clock_timestamp() WHERE id=$1"
        } else {
            "INSERT INTO secret_broker.secrets(id,description,scope,ciphertext,nonce)
             VALUES ($1,'AWS IAM Identity Center','global',$2,$3) ON CONFLICT DO NOTHING"
        };
        if sqlx::query(query)
            .bind(&self.id)
            .bind(ciphertext)
            .bind(nonce)
            .execute(&mut *tx)
            .await?
            .rows_affected()
            != 1
        {
            return Err(changed());
        }
        // Cancellation or expiry during an AWS call must still roll back.
        if Instant::now() >= self.deadline
            || state.aws.attempts.lock().await.remove(&self.key).is_none()
        {
            return Err(expired());
        }
        self.deadline = Instant::now();
        tx.commit().await?;
        Ok(())
    }
}
