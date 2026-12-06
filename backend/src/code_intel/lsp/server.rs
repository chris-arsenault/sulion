use super::*;

pub(super) struct RootLanguageServer {
    pulls_diagnostics: bool,
    resolves_code_actions: bool,
    spec: ServerSpec,
    root: PathBuf,
    transport: LspTransport,
    open_documents: HashMap<String, OpenDocument>,
    diagnostics: HashMap<String, Vec<Value>>,
    warmed_up: bool,
    started_at: Instant,
}

impl RootLanguageServer {
    pub(super) async fn spawn(
        spec: ServerSpec,
        root: &CodeRootSpec,
        warmup_timeout: Duration,
    ) -> anyhow::Result<Self> {
        let transport = LspTransport::spawn(spec, &root.path).await?;
        let root_uri = file_url(&root.path)?;
        let initialize = json!({
            "processId": null,
            "rootUri": root_uri,
            "rootPath": root.path.to_string_lossy(),
            "capabilities": {
                "textDocument": {
                    "definition": { "linkSupport": true },
                    "implementation": { "linkSupport": true },
                    "typeDefinition": { "linkSupport": true },
                    "hover": { "contentFormat": ["plaintext", "markdown"] },
                    "references": {},
                    "rename": {},
                    "diagnostic": {},
                    "publishDiagnostics": {"versionSupport":true},
                    "codeAction": {
                        "resolveSupport": { "properties": ["edit"] }
                    },
                    "synchronization": {
                        "dynamicRegistration": false,
                        "didSave": false,
                        "willSave": false,
                        "willSaveWaitUntil": false
                    }
                },
                "workspace": {
                    "workspaceEdit": { "documentChanges": true },
                    "configuration": true,
                    "workspaceFolders": true,
                    "didChangeConfiguration": { "dynamicRegistration": false },
                    "didChangeWatchedFiles": { "dynamicRegistration": false },
                    "symbol": { "dynamicRegistration": false }
                },
                "window": {
                    "workDoneProgress": true
                }
            },
            "initializationOptions": initialization_options(spec),
            "workspaceFolders": [{
                "uri": root_uri,
                "name": root.name
            }]
        });
        let capabilities = transport
            .request("initialize", initialize, warmup_timeout)
            .await?;
        transport.notify("initialized", json!({})).await?;
        Ok(Self {
            pulls_diagnostics: capabilities["capabilities"]["diagnosticProvider"].is_object()
                || capabilities["capabilities"]["diagnosticProvider"] == true,
            resolves_code_actions: capabilities["capabilities"]["codeActionProvider"]
                ["resolveProvider"]
                == true,
            spec,
            root: root.path.clone(),
            transport,
            open_documents: HashMap::new(),
            diagnostics: HashMap::new(),
            warmed_up: false,
            started_at: Instant::now(),
        })
    }

    pub(super) async fn request_locations(
        &mut self,
        request: LspLocationRequest<'_>,
    ) -> anyhow::Result<SemanticResponse> {
        let file_uri = file_url(request.file_path)?;
        self.sync_document(request.file_path, &file_uri, request.source)
            .await?;
        let position = lsp_position(request.source, request.line, request.col);
        let params = match request.kind {
            LspRequestKind::Rename(name) => {
                json!({"textDocument":{"uri":file_uri},"position":position,"newName":name})
            }
            LspRequestKind::Actions => {
                let target_line = position["line"].as_u64().unwrap_or(0);
                let line_diags = self.diagnostics_on_line(&file_uri, target_line);
                json!({"textDocument":{"uri":file_uri},"range":{"start":position,"end":position},"context":{"diagnostics":line_diags}})
            }
            LspRequestKind::Diagnostics => json!({"textDocument":{"uri":file_uri}}),
            LspRequestKind::Definition
            | LspRequestKind::Implementation
            | LspRequestKind::TypeDefinition
            | LspRequestKind::Hover => json!({
                "textDocument": { "uri": file_uri },
                "position": position
            }),
            LspRequestKind::References => json!({
                "textDocument": { "uri": file_uri },
                "position": position,
                "context": { "includeDeclaration": true }
            }),
        };
        let method = match request.kind {
            LspRequestKind::Definition => "textDocument/definition",
            LspRequestKind::References => "textDocument/references",
            LspRequestKind::Implementation => "textDocument/implementation",
            LspRequestKind::TypeDefinition => "textDocument/typeDefinition",
            LspRequestKind::Hover => "textDocument/hover",
            LspRequestKind::Rename(_) => "textDocument/rename",
            LspRequestKind::Actions => "textDocument/codeAction",
            LspRequestKind::Diagnostics => "textDocument/diagnostic",
        };
        let timeout = if !self.warmed_up && self.started_at.elapsed() < request.warmup_timeout {
            request.warmup_timeout
        } else {
            request.request_timeout
        };
        let result = if matches!(request.kind, LspRequestKind::Diagnostics)
            && !self.pulls_diagnostics
        {
            let version = self.open_documents[&file_uri].version;
            let mut reports = self.transport.reports.subscribe();
            let current = tokio::time::timeout(
                timeout,
                reports.wait_for(|map| {
                    map.get(&file_uri)
                        .is_some_and(|r| r["version"].is_null() || r["version"] == version)
                }),
            )
            .await
            .context("no diagnostic publication for current document")??;
            let report = &current[&file_uri];
            json!({"items":report["diagnostics"],"freshness":if report["version"].is_null() { "server omitted document version" } else { "document version matched" }})
        } else {
            self.transport.request(method, params, timeout).await?
        };
        let response = match request.kind {
            LspRequestKind::Rename(_) => {
                if result.is_null() {
                    SemanticResponse::Empty
                } else {
                    SemanticResponse::Report(result)
                }
            }
            LspRequestKind::Actions => self.finish_actions(result, request.request_timeout).await,
            LspRequestKind::Diagnostics => {
                self.finish_diagnostics(&file_uri, request.source, &result)?
            }
            LspRequestKind::Hover => parse_hover_response(&result),
            LspRequestKind::Definition
            | LspRequestKind::Implementation
            | LspRequestKind::TypeDefinition => {
                let locations = resolve_locations(&self.root, definition_locations(&result));
                if locations.is_empty() {
                    SemanticResponse::Empty
                } else {
                    SemanticResponse::Results(locations)
                }
            }
            LspRequestKind::References => {
                let locations = resolve_locations(&self.root, reference_locations(&result));
                if locations.is_empty() {
                    SemanticResponse::Empty
                } else {
                    SemanticResponse::Results(locations)
                }
            }
        };
        if !matches!(response, SemanticResponse::Empty)
            && !matches!(request.kind, LspRequestKind::Diagnostics)
        {
            self.warmed_up = true;
        }
        Ok(response)
    }

    fn diagnostics_on_line(&self, file_uri: &str, line: u64) -> Vec<Value> {
        let cached = self.diagnostics.get(file_uri).cloned();
        let pushed = self
            .transport
            .reports
            .borrow()
            .get(file_uri)
            .and_then(|r| r["diagnostics"].as_array().cloned());
        let source = cached.or(pushed).unwrap_or_default();
        source
            .into_iter()
            .filter(|diag| {
                let start = diag["range"]["start"]["line"].as_u64();
                let end = diag["range"]["end"]["line"].as_u64();
                match (start, end) {
                    (Some(s), Some(e)) => s <= line && line <= e,
                    _ => false,
                }
            })
            .collect()
    }

    async fn finish_actions(&self, mut result: Value, timeout: Duration) -> SemanticResponse {
        let Some(actions) = result.as_array_mut() else {
            return SemanticResponse::Empty;
        };
        if actions.is_empty() {
            return SemanticResponse::Empty;
        }
        if self.resolves_code_actions {
            for action in actions.iter_mut().take(16) {
                if action["edit"].is_object() || action["title"].as_str().is_none() {
                    continue;
                }
                if let Ok(resolved) = self
                    .transport
                    .request("codeAction/resolve", action.clone(), timeout)
                    .await
                {
                    if resolved.is_object() {
                        *action = resolved;
                    }
                }
            }
        }
        SemanticResponse::Report(result)
    }

    fn finish_diagnostics(
        &mut self,
        file_uri: &str,
        source: &str,
        result: &Value,
    ) -> anyhow::Result<SemanticResponse> {
        let items = result["items"]
            .as_array()
            .context("server returned no full diagnostic report")?;
        let prior = self.diagnostics.insert(file_uri.to_owned(), items.clone());
        let findings: Vec<_> = items
            .iter()
            .map(|item| {
                let status = match &prior {
                    None => "baseline",
                    Some(old) if old.contains(item) => "unchanged",
                    Some(_) => "new",
                };
                json!({"status":status,"diagnostic":item})
            })
            .collect();
        Ok(SemanticResponse::Report(json!({
            "uri": file_uri,
            "snapshot": crate::code_intel::indexer::hash_bytes(source.as_bytes()),
            "findings": findings,
            "freshness": result["freshness"].as_str().unwrap_or("requested after document synchronization"),
            "resolved": prior.unwrap_or_default().into_iter().filter(|d| !items.contains(d)).collect::<Vec<_>>()
        })))
    }

    async fn sync_document(
        &mut self,
        file_path: &Path,
        file_uri: &str,
        source: &str,
    ) -> anyhow::Result<()> {
        let fingerprint = source_fingerprint(source);
        match self.open_documents.get_mut(file_uri) {
            Some(document) if document.fingerprint == fingerprint => Ok(()),
            Some(document) => {
                self.transport.reports.send_modify(|map| {
                    map.remove(file_uri);
                });
                document.version += 1;
                document.fingerprint = fingerprint;
                self.transport
                    .notify(
                        "textDocument/didChange",
                        json!({
                            "textDocument": {
                                "uri": file_uri,
                                "version": document.version
                            },
                            "contentChanges": [{ "text": source }]
                        }),
                    )
                    .await
            }
            None => {
                self.transport
                    .notify(
                        "textDocument/didOpen",
                        json!({
                            "textDocument": {
                                "uri": file_uri,
                                "languageId": self.spec.language_id_for_path(file_path),
                                "version": 1,
                                "text": source
                            }
                        }),
                    )
                    .await?;
                self.open_documents.insert(
                    file_uri.to_string(),
                    OpenDocument {
                        version: 1,
                        fingerprint,
                    },
                );
                Ok(())
            }
        }
    }
}

fn parse_hover_response(result: &Value) -> SemanticResponse {
    let contents = &result["contents"];
    let values = contents
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or(std::slice::from_ref(contents));
    let text = values
        .iter()
        .filter_map(|value| value.as_str().or_else(|| value["value"].as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        SemanticResponse::Empty
    } else {
        SemanticResponse::Hover(text)
    }
}
