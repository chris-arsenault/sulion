use super::*;
use axum::{
    extract::State,
    http::{HeaderMap, Uri},
    routing::{get, post},
    Json,
};
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};

#[derive(Default)]
struct Fixture {
    renewals: AtomicUsize,
    issued: AtomicUsize,
    reject: bool,
}

async fn fixture(reject: bool) -> (TestBroker, Arc<Fixture>) {
    let fixture = Arc::new(Fixture {
        reject,
        ..Default::default()
    });
    let app = Router::new()
        .route("/client/register", post(|Json(body): Json<Value>| async move {
            assert_eq!(body["scopes"], json!(["sso:account:access"]));
            Json(json!({"clientId":"cid","clientSecret":"private-client","clientSecretExpiresAt":4102444800_i64}))
        }))
        .route("/device_authorization",post(|Json(body): Json<Value>| async move {
            assert_eq!(body["startUrl"], "https://identitycenter.amazonaws.com/ssoins-example");
            Json(json!({"userCode":"ABCD-EFGH","deviceCode":"private-device","interval":1,
                "expiresIn":300,"verificationUriComplete":"https://example.awsapps.com/start/#/device?user_code=ABCD-EFGH"}))
        }))
        .route("/token",post(token))
        .route("/assignment/accounts",get(|uri:Uri| async move {
            if uri.query().unwrap_or("").contains("next_token=next") {
                Json(json!({"accountList":[{"accountId":"123456789012","accountName":"Demo","emailAddress":"private-email"}]}))
            } else { Json(json!({"accountList":[],"nextToken":"next"})) }
        }))
        .route("/assignment/roles",get(||async { Json(json!({"roleList":[{"roleName":"Developer"}]})) }))
        .route("/federation/credentials",get(credentials))
        .with_state(fixture.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (TestBroker::with_fixture(Some(addr)).await, fixture)
}

async fn token(
    State(f): State<Arc<Fixture>>,
    Json(body): Json<Value>,
) -> (StatusCode, HeaderMap, Json<Value>) {
    let mut headers = HeaderMap::new();
    assert_eq!(body["clientSecret"], "private-client");
    if body["grantType"] == "refresh_token" {
        f.renewals.fetch_add(1, Ordering::SeqCst);
        assert_eq!(body["refreshToken"], "private-refresh");
        if f.reject {
            headers.insert("x-amzn-errortype", "InvalidGrantException".parse().unwrap());
            return (
                StatusCode::BAD_REQUEST,
                headers,
                Json(json!({"error":"invalid_grant","error_description":"private-reason"})),
            );
        }
        return (
            StatusCode::OK,
            headers,
            Json(
                json!({"accessToken":"private-new","refreshToken":"private-rotated","expiresIn":3600}),
            ),
        );
    }
    assert_eq!(body["deviceCode"], "private-device");
    (
        StatusCode::OK,
        headers,
        Json(
            json!({"accessToken":"private-access","refreshToken":"private-refresh","expiresIn":20}),
        ),
    )
}

async fn credentials(State(f): State<Arc<Fixture>>, uri: Uri, headers: HeaderMap) -> Json<Value> {
    let query = uri.query().unwrap();
    assert!(query.contains("account_id=123456789012") && query.contains("role_name=Developer"));
    let i = f.issued.fetch_add(1, Ordering::SeqCst);
    let renewed = headers["x-amz-sso_bearer_token"] == "private-new";
    let ttl = if i == 0 { 90 } else { 3600 };
    Json(
        json!({"roleCredentials":{"accessKeyId": if renewed {"new-id"} else {"first-id"},
        "secretAccessKey":"secret-key","sessionToken":"session-token",
        "expiration": (chrono::Utc::now().timestamp()+ttl)*1000}}),
    )
}

async fn metadata(b: &TestBroker) -> Value {
    let (status, items) = b.manage("GET", "/v1/secrets", Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!items.to_string().contains("private-"));
    items[0].clone()
}

async fn start(b: &TestBroker, version: Value) -> Value {
    let (status, challenge) = b
        .manage(
            "POST",
            "/v1/aws/start",
            json!({"id":"demo","updated_at":version,
        "start_url":"https://identitycenter.amazonaws.com/ssoins-example","region":"us-east-1"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{challenge}");
    assert!(!challenge.to_string().contains("private-"));
    assert_eq!(challenge["user_code"], "ABCD-EFGH");
    json!({"attempt": challenge["attempt"]})
}

async fn connect(b: &TestBroker, version: Value) {
    let mut attempt = start(b, version).await;
    assert_eq!(
        b.manage("POST", "/v1/aws/poll", attempt.clone()).await.1["status"],
        "pending"
    );
    tokio::time::sleep(Duration::from_millis(1050)).await;
    let (status, choice) = b.manage("POST", "/v1/aws/poll", attempt.clone()).await;
    assert_eq!(status, StatusCode::OK, "{choice}");
    assert_eq!(
        choice,
        json!({"status":"select","accounts":[{"id":"123456789012","name":"Demo"}]})
    );
    attempt["account_id"] = json!("123456789012");
    assert_eq!(
        b.manage("POST", "/v1/aws/roles", attempt.clone()).await.1,
        json!(["Developer"])
    );
    attempt["role_name"] = json!("Developer");
    assert_eq!(
        b.manage("POST", "/v1/aws/finish", attempt.clone()).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        b.manage("POST", "/v1/aws/finish", attempt).await.0,
        StatusCode::BAD_REQUEST
    );
}

async fn grant(b: &TestBroker, pty: &Pty) {
    assert_eq!(
        b.manage(
            "POST",
            "/v1/grants",
            json!({"secret_id":"demo","scope":"repository","pty_session_id":pty.id})
        )
        .await
        .0,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn converts_existing_bundle_and_renews_once_for_concurrent_signed_commands() {
    let (b, f) = fixture(false).await;
    b.put_secret("demo",json!({"AWS_ACCESS_KEY_ID":"old","AWS_SECRET_ACCESS_KEY":"old","AWS_SESSION_TOKEN":"old","AWS_REGION":"eu-west-1"})).await;
    let pty = Pty::register(&b.app, Some("app")).await;
    grant(&b, &pty).await;
    connect(&b, metadata(&b).await["updated_at"].clone()).await;
    assert_eq!(metadata(&b).await["aws"]["role_name"], "Developer");
    let detail = b.manage("GET", "/v1/secrets/demo", Value::Null).await.1;
    assert_eq!(
        detail["env"],
        json!({"AWS_ACCESS_KEY_ID":"","AWS_SECRET_ACCESS_KEY":"","AWS_SESSION_TOKEN":"","AWS_REGION":""})
    );
    assert_eq!(
        b.manage("PUT", "/v1/secrets/demo", detail.clone()).await.0,
        StatusCode::BAD_REQUEST
    );
    let mut settings = detail;
    settings["env"] = json!({"AWS_REGION":""});
    settings["description"] = json!("Demo role");
    assert_eq!(
        b.manage("PUT", "/v1/secrets/demo", settings).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(metadata(&b).await["description"], "Demo role");
    let (a, c) = tokio::join!(pty.redeem(&b.app), pty.redeem(&b.app));
    assert_eq!(a, c);
    assert_eq!(
        a,
        (
            StatusCode::OK,
            json!({"env":{"AWS_ACCESS_KEY_ID":"new-id","AWS_SECRET_ACCESS_KEY":"secret-key","AWS_SESSION_TOKEN":"session-token","AWS_REGION":"eu-west-1"}})
        )
    );
    assert_eq!(f.renewals.load(Ordering::SeqCst), 1);
    assert_eq!(f.issued.load(Ordering::SeqCst), 2);
    let pending = start(&b, metadata(&b).await["updated_at"].clone()).await;
    assert_eq!(
        b.manage("POST", "/v1/aws/demo/disconnect", Value::Null)
            .await
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(pty.redeem(&b.app).await.0, StatusCode::FORBIDDEN);
    tokio::time::sleep(Duration::from_millis(1050)).await;
    assert_eq!(
        b.manage("POST", "/v1/aws/poll", pending).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(metadata(&b).await["aws"]["status"], "disconnected");
    assert_eq!(
        b.manage(
            "POST",
            "/v1/grants",
            json!({"secret_id":"demo","scope":"repository","pty_session_id":pty.id})
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    b.drop().await;
}

#[tokio::test]
async fn expired_session_requires_new_approval_for_the_same_role() {
    let (b, f) = fixture(true).await;
    assert_eq!(
        request(b.app.clone(), "POST", "/v1/aws/start", json!({}), false)
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let cancelled = start(&b, Value::Null).await;
    b.manage("POST", "/v1/aws/cancel", cancelled.clone()).await;
    assert_eq!(
        b.manage("POST", "/v1/aws/poll", cancelled).await.0,
        StatusCode::BAD_REQUEST
    );
    connect(&b, Value::Null).await;
    let pty = Pty::register(&b.app, Some("demo")).await;
    assert_eq!(pty.redeem(&b.app).await.0, StatusCode::FORBIDDEN);
    grant(&b, &pty).await;
    let (status, reason) = pty.redeem(&b.app).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{reason}");
    assert!(!reason.to_string().contains("private-"));
    assert_eq!(f.renewals.load(Ordering::SeqCst), 1);
    let item = metadata(&b).await;
    assert_eq!(item["aws"]["status"], "reauthenticate");
    let attempt = start(&b, item["updated_at"].clone()).await;
    tokio::time::sleep(Duration::from_millis(1050)).await;
    assert_eq!(
        b.manage("POST", "/v1/aws/poll", attempt).await.1["status"],
        "reauthenticated"
    );
    assert_eq!(
        pty.redeem(&b.app).await.1["env"]["AWS_ACCESS_KEY_ID"],
        "first-id"
    );
    b.drop().await;
}

#[tokio::test]
async fn shadowed_aws_grant_never_refreshes_or_supplies_a_partial_session() {
    let (b, f) = fixture(false).await;
    connect(&b, Value::Null).await;
    let pty = Pty::register(&b.app, Some("app")).await;
    b.put_secret(
        "static",
        json!({"AWS_ACCESS_KEY_ID":"other","AWS_SECRET_ACCESS_KEY":"other-key"}),
    )
    .await;
    for grant in [
        json!({"secret_id":"demo","scope":"all_terminals","programs":["aws"]}),
        json!({"secret_id":"static","scope":"terminal","pty_session_id":pty.id,"ttl_seconds":600}),
    ] {
        assert_eq!(
            b.manage("POST", "/v1/grants", grant).await.0,
            StatusCode::CREATED
        );
    }
    assert_eq!(
        pty.run(&b.app, "aws").await.1,
        json!({"env":{"AWS_ACCESS_KEY_ID":"other","AWS_SECRET_ACCESS_KEY":"other-key"}})
    );
    grant(&b, &pty).await;
    assert_eq!(pty.run(&b.app, "aws").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(f.renewals.load(Ordering::SeqCst), 0);
    b.drop().await;
}
