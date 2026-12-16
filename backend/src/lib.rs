use std::sync::Arc;
use std::time::Instant;

use axum::Router;
use tokio::sync::{broadcast, RwLock};
use uuid::Uuid;

pub mod activity;
pub mod agent;
pub mod api;
pub mod archive;
pub mod auth;
pub mod background;
pub mod brain;
pub mod brain_cli;
pub mod cli_http;
pub mod code_cli;
pub mod code_intel;
pub mod codex;
pub mod config;
pub mod container_runner;
pub mod correlate;
pub mod credential_helper;
pub mod db;
pub mod devenv;
pub mod dora;
pub mod e2e;
pub mod emulator;
pub mod file_preview;
pub mod future_prompts;
pub mod git;
pub mod git_activity;
pub mod ingest;
pub mod library;
pub mod maintenance;
pub mod message;
pub mod meta_repos;
pub mod metrics;
pub mod model_switches;
pub mod node_protocol;
pub mod node_runtime;
pub mod notifications;
pub mod plan_cli;
pub mod plans;
pub mod project;
pub mod pty;
pub mod repo_ci;
pub mod repo_lifecycle;
pub mod repo_state;
pub mod retrieval;
pub mod retrieval_cli;
pub mod secret_broker;
pub mod secret_protocol;
pub mod secret_pty;
pub mod service;
pub mod session_topics;
pub mod submitted_prompts;
pub mod tenant;
pub mod uploads;
pub mod workspace;
pub mod worktree;

#[derive(Default)]
pub struct WsTestHooks {
    sessions: RwLock<std::collections::HashMap<Uuid, broadcast::Sender<()>>>,
}

impl WsTestHooks {
    pub async fn subscribe(&self, session_id: Uuid) -> broadcast::Receiver<()> {
        let mut sessions = self.sessions.write().await;
        sessions
            .entry(session_id)
            .or_insert_with(|| broadcast::channel(8).0)
            .subscribe()
    }

    pub async fn drop_live_ws(&self, session_id: Uuid) -> bool {
        let sessions = self.sessions.read().await;
        let Some(tx) = sessions.get(&session_id) else {
            return false;
        };
        tx.send(()).is_ok()
    }
}

#[derive(Clone)]
pub struct AppState {
    pub pool: db::Pool,
    pub pty: Arc<pty::PtyManager>,
    pub repos_root: std::path::PathBuf,
    pub workspaces_root: std::path::PathBuf,
    pub library_root: std::path::PathBuf,
    pub repo_state: Arc<repo_state::RepoStateManager>,
    pub workspace_state: Arc<worktree::WorkspaceManager>,
    /// Shared with the background ingester task so the app-state sampler
    /// can read its runtime totals.
    pub ingester: Arc<ingest::Ingester>,
    /// Timestamp the app was constructed. Surfaced as `uptime_seconds`.
    pub start_time: Instant,
    pub app_state_cache: Arc<api::AppStateCache>,
    pub stats_cache: Arc<api::StatsCache>,
    /// E2E-only hook that can ask active websocket attachers to close.
    pub ws_test_hooks: Arc<WsTestHooks>,
    /// Short-lived, one-use credentials for browser WebSocket handshakes.
    pub ws_tickets: Arc<api::WsTicketStore>,
    /// Durable development-node registry and authenticated transport. Local
    /// mutations and terminal attachment always cross it; standalone differs
    /// only in that its node runs in this process over loopback.
    pub node_control: Arc<node_protocol::NodeControl>,
    /// Optional JWT auth validator. Production wiring enables this;
    /// most unit tests keep it unset and exercise handlers directly.
    pub auth: Option<Arc<auth::AuthState>>,
    pub upload_store: tokio::sync::OnceCell<uploads::store::StagingStore>,
}

impl AppState {
    pub fn new(
        pool: db::Pool,
        repos_root: std::path::PathBuf,
        workspaces_root: std::path::PathBuf,
        library_root: std::path::PathBuf,
        ingester: Arc<ingest::Ingester>,
    ) -> Arc<Self> {
        Self::new_with_auth(
            pool,
            repos_root,
            workspaces_root,
            library_root,
            ingester,
            None,
        )
    }

    pub fn new_with_auth(
        pool: db::Pool,
        repos_root: std::path::PathBuf,
        workspaces_root: std::path::PathBuf,
        library_root: std::path::PathBuf,
        ingester: Arc<ingest::Ingester>,
        auth: Option<Arc<auth::AuthState>>,
    ) -> Arc<Self> {
        let pty = pty::PtyManager::new(pool.clone());
        let repo_lifecycle_gate = repo_lifecycle::RepoLifecycleGate::default();
        let repo_state = repo_state::RepoStateManager::new(
            pool.clone(),
            repos_root.clone(),
            repo_lifecycle_gate.clone(),
        );
        let workspace_state = worktree::WorkspaceManager::new(
            pool.clone(),
            repos_root.clone(),
            workspaces_root.clone(),
            repo_lifecycle_gate,
        );
        let node_control = node_protocol::NodeControl::new(pool.clone());
        Arc::new(Self {
            pool,
            pty,
            repos_root,
            workspaces_root,
            library_root,
            repo_state,
            workspace_state,
            ingester,
            start_time: Instant::now(),
            app_state_cache: Arc::new(api::AppStateCache::new()),
            stats_cache: Arc::new(api::StatsCache::new()),
            ws_test_hooks: Arc::new(WsTestHooks::default()),
            ws_tickets: Arc::new(api::WsTicketStore::default()),
            node_control,
            auth,
            upload_store: tokio::sync::OnceCell::new(),
        })
    }
}

pub fn app(state: Arc<AppState>) -> Router {
    api::router(state.clone()).with_state(state)
}

/// Verifies that the embedded migration set parses and is visible to the
/// compile-time migrator. Does not require a running database.
pub fn embedded_migrations_present() -> bool {
    !sqlx::migrate!("./migrations").migrations.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_embedded_at_compile_time() {
        assert!(embedded_migrations_present());
    }
}
