use super::*;

pub(super) struct RootLanguageServer {
    pulls_diagnostics: bool,
    spec: ServerSpec,
    root: PathBuf,
    transport: LspTransport,
    open_documents: HashMap<String, OpenDocument>,
    diagnostics: HashMap<String, Vec<Value>>,
    semantic_request_count: u64,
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
                    "codeAction": {},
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
            spec,
            root: root.path.clone(),
            transport,
            open_documents: HashMap::new(),
            diagnostics: HashMap::new(),
            semantic_request_count: 0,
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
                json!({"textDocument":{"uri":file_uri},"range":{"start":position,"end":position},"context":{"diagnostics":[]}})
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
        let timeout = if self.semantic_request_count == 0 {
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
        self.semantic_request_count += 1;
        let locations = match request.kind {
            LspRequestKind::Rename(_) | LspRequestKind::Actions => {
                return Ok(if result.is_null() {
                    SemanticResponse::Empty
                } else {
                    SemanticResponse::Report(result)
                })
            }
            LspRequestKind::Diagnostics => {
                let items = result["items"]
                    .as_array()
                    .context("server returned no full diagnostic report")?;
                let prior = self.diagnostics.insert(file_uri.clone(), items.clone());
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
                return Ok(SemanticResponse::Report(json!({"uri":file_uri,
                    "snapshot":crate::code_intel::indexer::hash_bytes(request.source.as_bytes()),"findings":findings,
                    "freshness":result["freshness"].as_str().unwrap_or("requested after document synchronization"),
                    "resolved":prior.unwrap_or_default().into_iter().filter(|d| !items.contains(d)).collect::<Vec<_>>()
                })));
            }
            LspRequestKind::Hover => {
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
                return Ok(if text.is_empty() {
                    SemanticResponse::Empty
                } else {
                    SemanticResponse::Hover(text)
                });
            }
            LspRequestKind::Definition
            | LspRequestKind::Implementation
            | LspRequestKind::TypeDefinition => definition_locations(&result),
            LspRequestKind::References => reference_locations(&result),
        };
        let locations = resolve_locations(&self.root, locations);
        Ok(if locations.is_empty() {
            SemanticResponse::Empty
        } else {
            SemanticResponse::Results(locations)
        })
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
