use super::*;

#[derive(Clone)]
pub(in crate::retrieval) struct EmbeddingClient {
    pub(in crate::retrieval) http: reqwest::Client,
    pub(in crate::retrieval) service_url: String,
    pub(in crate::retrieval) model: String,
    pub(in crate::retrieval) dimensions: i32,
}

/// Embedding servers cap the number of inputs per request — text-embeddings-
/// inference defaults to `--max-client-batch-size 32` and returns HTTP 422
/// ("batch size N > maximum allowed batch size 32") above it. The indexer's
/// logical `embedding_batch_size` is a DB-processing granularity that may be
/// larger, so each embedding call is split into HTTP sub-batches no larger than
/// this. 32 is TEI's default and a safe lower bound for other servers.
pub(in crate::retrieval) const EMBEDDING_HTTP_MAX_BATCH: usize = 32;

const MAX_HTTP_ATTEMPTS: u32 = 4;
const BASE_BACKOFF_MS: u64 = 100;
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

enum BatchError {
    Transient(RetrievalError),
    Client(RetrievalError),
}

impl EmbeddingClient {
    pub(in crate::retrieval) async fn embed_one(
        &self,
        text: &str,
    ) -> Result<Vec<f32>, RetrievalError> {
        let mut embeddings = self.embed_batch(&[text.to_string()]).await?;
        embeddings
            .pop()
            .ok_or_else(|| RetrievalError::unavailable("embedding response was empty"))
    }

    pub(in crate::retrieval) async fn embed_batch(
        &self,
        input: &[String],
    ) -> Result<Vec<Vec<f32>>, RetrievalError> {
        self.embed_batch_partial(input).await?.into_iter().collect()
    }

    /// Embeds `input` in HTTP sub-batches. Transient/service errors fail the
    /// whole call (`Err`); non-429 4xx errors on a multi-item batch fall back
    /// to per-item embedding so a single bad input fails only its own slot
    /// instead of poisoning its siblings.
    pub(in crate::retrieval) async fn embed_batch_partial(
        &self,
        input: &[String],
    ) -> Result<Vec<Result<Vec<f32>, RetrievalError>>, RetrievalError> {
        let mut out = Vec::with_capacity(input.len());
        for chunk in input.chunks(EMBEDDING_HTTP_MAX_BATCH) {
            out.extend(self.embed_http_batch_partial(chunk).await?);
        }
        Ok(out)
    }

    async fn embed_http_batch_partial(
        &self,
        input: &[String],
    ) -> Result<Vec<Result<Vec<f32>, RetrievalError>>, RetrievalError> {
        if input.is_empty() {
            return Ok(Vec::new());
        }
        match self.send_http_batch(input).await {
            Ok(vectors) => Ok(vectors.into_iter().map(Ok).collect()),
            Err(BatchError::Transient(err)) => Err(err),
            Err(BatchError::Client(err)) if input.len() == 1 => Ok(vec![Err(err)]),
            Err(BatchError::Client(_)) => {
                let mut results = Vec::with_capacity(input.len());
                for item in input {
                    match self.send_http_batch(std::slice::from_ref(item)).await {
                        Ok(mut vectors) => match vectors.pop() {
                            Some(vector) => results.push(Ok(vector)),
                            None => results.push(Err(RetrievalError::unavailable(
                                "embedding response was empty",
                            ))),
                        },
                        Err(BatchError::Client(item_err)) => results.push(Err(item_err)),
                        Err(BatchError::Transient(err)) => return Err(err),
                    }
                }
                Ok(results)
            }
        }
    }

    /// One embedding request for an input batch already within the server's
    /// per-request limit (see [`EMBEDDING_HTTP_MAX_BATCH`]). Retries HTTP 429
    /// (honoring `Retry-After`), 5xx, and transport failures with exponential
    /// backoff; returns non-429 4xx immediately as `BatchError::Client`.
    async fn send_http_batch(&self, input: &[String]) -> Result<Vec<Vec<f32>>, BatchError> {
        let endpoint = format!("{}/v1/embeddings", self.service_url.trim_end_matches('/'));
        let mut last_error = None;
        for attempt in 1..=MAX_HTTP_ATTEMPTS {
            let response = match self
                .http
                .post(&endpoint)
                .json(&EmbeddingRequest {
                    model: self.model.as_str(),
                    input,
                    encoding_format: "float",
                    dimensions: Some(self.dimensions),
                })
                .send()
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    last_error = Some(RetrievalError::unavailable(format!(
                        "embedding request failed: {err}"
                    )));
                    if attempt < MAX_HTTP_ATTEMPTS {
                        tokio::time::sleep(backoff_delay(attempt)).await;
                    }
                    continue;
                }
            };

            let status = response.status();
            if status.is_success() {
                let parsed = response.json::<EmbeddingResponse>().await.map_err(|err| {
                    BatchError::Transient(RetrievalError::unavailable(format!(
                        "invalid embedding response: {err}"
                    )))
                })?;
                return validate_embedding_response(parsed, input.len(), self.dimensions)
                    .map_err(BatchError::Transient);
            }

            let retry_after = if status == StatusCode::TOO_MANY_REQUESTS {
                parse_retry_after(response.headers())
            } else {
                None
            };
            let body = response.text().await.unwrap_or_default();
            let detail = body.trim();
            let err = if detail.is_empty() {
                RetrievalError::unavailable(format!("embedding request failed: HTTP {status}"))
            } else {
                let snippet: String = detail.chars().take(200).collect();
                RetrievalError::unavailable(format!(
                    "embedding request failed: HTTP {status}: {snippet}"
                ))
            };

            if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
                last_error = Some(err);
                if attempt < MAX_HTTP_ATTEMPTS {
                    tokio::time::sleep(retry_after.unwrap_or_else(|| backoff_delay(attempt))).await;
                }
                continue;
            }

            if matches!(
                status,
                StatusCode::BAD_REQUEST
                    | StatusCode::PAYLOAD_TOO_LARGE
                    | StatusCode::UNPROCESSABLE_ENTITY
            ) {
                return Err(BatchError::Client(err));
            }
            return Err(BatchError::Transient(err));
        }

        Err(BatchError::Transient(last_error.unwrap_or_else(|| {
            RetrievalError::unavailable("embedding request failed")
        })))
    }
}

fn backoff_delay(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(6);
    Duration::from_millis(BASE_BACKOFF_MS.saturating_mul(1_u64 << shift))
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let raw = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(Duration::from_secs(seconds).min(MAX_RETRY_AFTER));
    }
    if let Ok(date) = DateTime::parse_from_rfc2822(raw) {
        let delta = date.with_timezone(&Utc) - Utc::now();
        let secs = delta.num_seconds().max(0) as u64;
        return Some(Duration::from_secs(secs).min(MAX_RETRY_AFTER));
    }
    None
}

fn validate_embedding_response(
    response: EmbeddingResponse,
    input_len: usize,
    expected_dimensions: i32,
) -> Result<Vec<Vec<f32>>, RetrievalError> {
    let mut data = response.data;
    if data.len() != input_len {
        return Err(RetrievalError::unavailable(format!(
            "embedding response length mismatch: expected {}, got {}",
            input_len,
            data.len()
        )));
    }
    data.sort_by_key(|item| item.index);
    let expected_dims = usize::try_from(expected_dimensions).unwrap_or(0);
    for (expected_index, item) in data.iter().enumerate() {
        if item.index != expected_index as i32 {
            return Err(RetrievalError::unavailable(format!(
                "embedding response index mismatch: expected {expected_index}, got {}",
                item.index
            )));
        }
        if item.embedding.len() != expected_dims {
            return Err(RetrievalError::unavailable(format!(
                "embedding dimension mismatch at index {expected_index}: expected {expected_dims}, got {}",
                item.embedding.len()
            )));
        }
        if item.embedding.iter().any(|value| !value.is_finite()) {
            return Err(RetrievalError::unavailable(format!(
                "embedding contains non-finite value at index {expected_index}"
            )));
        }
        let norm_sq: f64 = item
            .embedding
            .iter()
            .map(|&value| f64::from(value) * f64::from(value))
            .sum();
        if !(norm_sq > 0.0 && norm_sq.is_finite()) {
            return Err(RetrievalError::unavailable(format!(
                "embedding has zero or invalid norm at index {expected_index}"
            )));
        }
    }
    Ok(data.into_iter().map(|item| item.embedding).collect())
}

#[derive(Serialize)]
struct EmbeddingRequest<'a> {
    model: &'a str,
    input: &'a [String],
    encoding_format: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<i32>,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingItem>,
}

#[derive(Deserialize)]
struct EmbeddingItem {
    index: i32,
    embedding: Vec<f32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;

    #[test]
    fn validate_accepts_valid_out_of_order_response() {
        let resp = EmbeddingResponse {
            data: vec![
                EmbeddingItem {
                    index: 1,
                    embedding: vec![0.0, 1.0, 0.0],
                },
                EmbeddingItem {
                    index: 0,
                    embedding: vec![1.0, 0.0, 0.0],
                },
            ],
        };
        let vectors = validate_embedding_response(resp, 2, 3).expect("valid");
        assert_eq!(vectors[0], vec![1.0, 0.0, 0.0]);
        assert_eq!(vectors[1], vec![0.0, 1.0, 0.0]);
    }

    #[test]
    fn validate_rejects_duplicate_and_out_of_range_indices() {
        let dup = EmbeddingResponse {
            data: vec![
                EmbeddingItem {
                    index: 0,
                    embedding: vec![1.0, 0.0],
                },
                EmbeddingItem {
                    index: 0,
                    embedding: vec![0.0, 1.0],
                },
            ],
        };
        assert!(validate_embedding_response(dup, 2, 2).is_err());

        let oob = EmbeddingResponse {
            data: vec![EmbeddingItem {
                index: 1,
                embedding: vec![1.0, 0.0],
            }],
        };
        assert!(validate_embedding_response(oob, 1, 2).is_err());
    }

    #[test]
    fn validate_rejects_bad_dims_non_finite_and_zero_norm() {
        let wrong_dims = EmbeddingResponse {
            data: vec![EmbeddingItem {
                index: 0,
                embedding: vec![1.0, 0.0],
            }],
        };
        assert!(validate_embedding_response(wrong_dims, 1, 3).is_err());

        let nan = EmbeddingResponse {
            data: vec![EmbeddingItem {
                index: 0,
                embedding: vec![f32::NAN, 1.0],
            }],
        };
        assert!(validate_embedding_response(nan, 1, 2).is_err());

        let zero = EmbeddingResponse {
            data: vec![EmbeddingItem {
                index: 0,
                embedding: vec![0.0, 0.0],
            }],
        };
        assert!(validate_embedding_response(zero, 1, 2).is_err());
    }

    #[test]
    fn parse_retry_after_handles_seconds_and_caps_maximum() {
        let mut headers = HeaderMap::new();
        headers.insert(header::RETRY_AFTER, "2".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), Some(Duration::from_secs(2)));

        headers.insert(header::RETRY_AFTER, "9999".parse().unwrap());
        assert_eq!(parse_retry_after(&headers), Some(MAX_RETRY_AFTER));
    }

    #[tokio::test]
    async fn retries_429_and_5xx_then_succeeds() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = calls.clone();
        let app = axum::Router::new().route(
            "/v1/embeddings",
            axum::routing::post(move || {
                let calls_ref = calls_ref.clone();
                async move {
                    let n = calls_ref.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        return (
                            StatusCode::TOO_MANY_REQUESTS,
                            [(header::RETRY_AFTER, "0")],
                            "slow down",
                        )
                            .into_response();
                    }
                    if n == 1 {
                        return (StatusCode::SERVICE_UNAVAILABLE, "upstream busy").into_response();
                    }
                    Json(serde_json::json!({
                        "data": [{"index": 0, "embedding": [1.0, 0.0, 0.0, 0.0]}]
                    }))
                    .into_response()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = EmbeddingClient {
            http: reqwest::Client::new(),
            service_url: format!("http://{addr}"),
            model: "test-model".to_string(),
            dimensions: 4,
        };
        let vec = client.embed_one("hello").await.expect("should recover");
        assert_eq!(vec, vec![1.0, 0.0, 0.0, 0.0]);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn falls_back_per_item_on_4xx_without_poisoning_siblings() {
        let app = axum::Router::new().route(
            "/v1/embeddings",
            axum::routing::post(|Json(body): Json<Value>| async move {
                let inputs = body["input"].as_array().cloned().unwrap_or_default();
                if inputs
                    .iter()
                    .any(|v| v.as_str().unwrap_or_default().contains("BAD_INPUT"))
                {
                    return (StatusCode::BAD_REQUEST, "invalid input text").into_response();
                }
                let data: Vec<Value> = inputs
                    .into_iter()
                    .enumerate()
                    .map(|(i, _)| serde_json::json!({"index": i, "embedding": [1.0, 0.0]}))
                    .collect();
                Json(serde_json::json!({ "data": data })).into_response()
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = EmbeddingClient {
            http: reqwest::Client::new(),
            service_url: format!("http://{addr}"),
            model: "test-model".to_string(),
            dimensions: 2,
        };
        let results = client
            .embed_batch_partial(&[
                "good one".to_string(),
                "BAD_INPUT".to_string(),
                "good two".to_string(),
            ])
            .await
            .expect("partial batch should not abort");
        assert_eq!(results.len(), 3);
        assert!(results[0].is_ok());
        assert!(results[1].is_err());
        assert!(results[2].is_ok());

        // Single bad item surfaces a clean error on embed_one.
        assert!(client.embed_one("BAD_INPUT").await.is_err());
    }

    #[tokio::test]
    async fn auth_and_routing_4xx_abort_batch_without_per_item_fanout() {
        for status in [
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
        ] {
            let calls = Arc::new(AtomicUsize::new(0));
            let calls_ref = calls.clone();
            let app = axum::Router::new().route(
                "/v1/embeddings",
                axum::routing::post(move || {
                    let calls_ref = calls_ref.clone();
                    async move {
                        calls_ref.fetch_add(1, Ordering::SeqCst);
                        (status, "gateway error").into_response()
                    }
                }),
            );
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move {
                let _ = axum::serve(listener, app).await;
            });

            let client = EmbeddingClient {
                http: reqwest::Client::new(),
                service_url: format!("http://{addr}"),
                model: "test-model".to_string(),
                dimensions: 2,
            };
            let err = client
                .embed_batch_partial(&["one".to_string(), "two".to_string(), "three".to_string()])
                .await
                .expect_err("auth/routing outage must abort batch, not mark items failed");
            assert_eq!(err.status, StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                calls.load(Ordering::SeqCst),
                1,
                "status {status} must not retry or fan out per item"
            );
        }
    }
}
