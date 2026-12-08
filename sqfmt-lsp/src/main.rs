use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::Deserialize;
use std::path::{Path, PathBuf};

use sqfmt_lib::config::{FileConfig, Format};
use sqformat_lsp::{
    DeclarationKind, LexicalToken, OwnedDeclaration, OwnedDocumentSymbol, SemanticDocument,
    TOKEN_MODIFIERS, TOKEN_TYPES, TypeIdentity, VmTargets, analyze_document, full_document_range,
    is_valid_identifier, offset_at, semantic_document, semantic_tokens,
};
use tower_lsp_server::jsonrpc::Result;
use tower_lsp_server::ls_types::*;
use tower_lsp_server::{Client, LanguageServer, LspService, Server};

mod workspace;

use workspace::{DiagnosticTables, IndexedFile, LintConfigs, ResolvedType, WorkspaceIndex};

/// Workspace checks can cascade when a declaration is incomplete while the user is typing.
const MAX_WORKSPACE_DIAGNOSTICS: usize = 500;
const MAX_LINT_DIAGNOSTICS: usize = 100;
const WORKSPACE_DIAGNOSTIC_DEBOUNCE: Duration = Duration::from_millis(300);

#[derive(Debug)]
struct Document {
    analysis_limited: bool,
    text: String,
    symbols: Vec<OwnedDocumentSymbol>,
    semantic: SemanticDocument,
    lint: sqfmt_lint::Analysis,
    /// Kept from the document's one analysis so a semantic-token request does not tokenize again.
    lexical: Vec<LexicalToken>,
    local_diagnostics: Vec<Diagnostic>,
    version: i32,
}

#[derive(Debug, Default)]
struct DocumentGeneration {
    serial: u64,
    pending: bool,
    version: i32,
}

#[derive(Debug)]
struct Backend {
    client: Client,
    documents: Arc<RwLock<HashMap<Uri, Arc<Document>>>>,
    document_generations: std::sync::Mutex<HashMap<Uri, DocumentGeneration>>,
    document_ready: tokio::sync::Notify,
    pending_file_updates: AtomicU64,
    workspace: Arc<RwLock<WorkspaceIndex>>,
    published_lint_files: Arc<RwLock<HashSet<Uri>>>,
    provide_formatting: AtomicBool,
    advisory_lints: AtomicBool,
    watch_files: AtomicBool,
    /// A config file the client named, used instead of discovering one.
    config_file: RwLock<Option<PathBuf>>,
    workspace_diagnostic_generation: Arc<AtomicU64>,
    workspace_diagnostics_running: Arc<AtomicBool>,
    diagnostic_publication: Arc<tokio::sync::Mutex<()>>,
    /// Config problems already logged, so a broken config is reported once rather than on every
    /// diagnostic pass. Cleared when a config file changes.
    logged_config_messages: Arc<std::sync::Mutex<HashSet<String>>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct InitializationOptions {
    #[serde(default = "default_true")]
    provide_formatting: bool,
    #[serde(default)]
    advisory_lints: bool,
    /// A config file to use instead of discovering one, which mirrors the CLI's `--config`.
    #[serde(default)]
    config_file: Option<String>,
    /// External Squirrel declarations to index without treating them as workspace projects.
    #[serde(default)]
    api_source_roots: Vec<PathBuf>,
}

fn default_true() -> bool {
    true
}

impl Default for InitializationOptions {
    fn default() -> Self {
        Self {
            provide_formatting: true,
            advisory_lints: false,
            config_file: None,
            api_source_roots: Vec::new(),
        }
    }
}

impl Backend {
    fn new(client: Client) -> Self {
        Self {
            client,
            documents: Arc::new(RwLock::new(HashMap::new())),
            document_generations: std::sync::Mutex::new(HashMap::new()),
            document_ready: tokio::sync::Notify::new(),
            pending_file_updates: AtomicU64::new(0),
            workspace: Arc::new(RwLock::new(WorkspaceIndex::default())),
            published_lint_files: Arc::new(RwLock::new(HashSet::new())),
            provide_formatting: AtomicBool::new(true),
            advisory_lints: AtomicBool::new(false),
            watch_files: AtomicBool::new(false),
            config_file: RwLock::new(None),
            workspace_diagnostic_generation: Arc::new(AtomicU64::new(0)),
            workspace_diagnostics_running: Arc::new(AtomicBool::new(false)),
            diagnostic_publication: Arc::new(tokio::sync::Mutex::new(())),
            logged_config_messages: Arc::new(std::sync::Mutex::new(HashSet::new())),
        }
    }

    async fn log_config_messages(
        client: &Client,
        logged: &std::sync::Mutex<HashSet<String>>,
        messages: Vec<String>,
    ) {
        let new_messages = {
            let mut logged = logged.lock().expect("config message lock poisoned");
            messages
                .into_iter()
                .filter(|message| logged.insert(message.clone()))
                .collect::<Vec<_>>()
        };
        for message in new_messages {
            client.log_message(MessageType::WARNING, message).await;
        }
    }

    /// Syntax and per-document checks, plus the checks that need the workspace index.
    #[allow(clippy::too_many_arguments)]
    fn diagnostics(
        workspace: &WorkspaceIndex,
        tables: &DiagnosticTables<'_>,
        uri: &Uri,
        text: &str,
        semantic: &SemanticDocument,
        local_diagnostics: &[Diagnostic],
        lint_diagnostics: &[Diagnostic],
        lint_options: &sqfmt_lint::LintOptions,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = local_diagnostics.to_vec();
        diagnostics.extend(
            workspace
                .semantic_diagnostics(tables, uri, text, semantic, lint_options)
                .into_iter()
                .take(MAX_WORKSPACE_DIAGNOSTICS),
        );
        diagnostics.extend(lint_diagnostics.iter().take(MAX_LINT_DIAGNOSTICS).cloned());
        diagnostics
    }

    async fn publish_open_diagnostics(&self) {
        let config_file = self
            .config_file
            .read()
            .expect("config lock poisoned")
            .clone();
        let documents = self
            .documents
            .read()
            .expect("document lock poisoned")
            .clone();
        if documents.is_empty() {
            return;
        }
        let workspace = self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .clone();
        let generation = self.workspace_diagnostic_generation.load(Ordering::Acquire);
        let advisory_lints = self.advisory_lints.load(Ordering::Relaxed);
        let (publications, messages) = tokio::task::spawn_blocking(move || {
            let mut configs = LintConfigs::default();
            // Built once here rather than per document; each is a pass over the whole workspace.
            let tables = workspace.diagnostic_tables();
            let publications = documents
                .iter()
                .map(|(uri, document)| {
                    let lint_options = workspace.lint_options(
                        uri,
                        advisory_lints,
                        config_file.as_deref(),
                        &mut configs,
                    );
                    let lint_diagnostics =
                        workspace.lint_diagnostics(&tables, uri, lint_options.clone());
                    let diagnostics = if workspace.is_api_file(uri) {
                        Vec::new()
                    } else {
                        Self::diagnostics(
                            &workspace,
                            &tables,
                            uri,
                            &document.text,
                            &document.semantic,
                            &document.local_diagnostics,
                            &lint_diagnostics,
                            &lint_options,
                        )
                    };
                    (uri.clone(), diagnostics, Some(document.version))
                })
                .collect::<Vec<_>>();
            (publications, configs.messages)
        })
        .await
        .expect("open diagnostics task panicked");
        Self::log_config_messages(&self.client, &self.logged_config_messages, messages).await;
        for (uri, diagnostics, version) in publications {
            let _publication = self.diagnostic_publication.lock().await;
            if self.workspace_diagnostic_generation.load(Ordering::Acquire) != generation {
                return;
            }
            if self
                .documents
                .read()
                .expect("document lock poisoned")
                .get(&uri)
                .map(|document| document.version)
                != version
            {
                continue;
            }
            self.client
                .publish_diagnostics(uri, diagnostics, version)
                .await;
        }
    }

    fn schedule_workspace_diagnostics(&self) {
        self.workspace_diagnostic_generation
            .fetch_add(1, Ordering::AcqRel);
        if self
            .workspace_diagnostics_running
            .swap(true, Ordering::AcqRel)
        {
            return;
        }

        let client = self.client.clone();
        let documents = Arc::clone(&self.documents);
        let workspace = Arc::clone(&self.workspace);
        let published_lint_files = Arc::clone(&self.published_lint_files);
        let generation = Arc::clone(&self.workspace_diagnostic_generation);
        let running = Arc::clone(&self.workspace_diagnostics_running);
        let diagnostic_publication = Arc::clone(&self.diagnostic_publication);
        let logged_config_messages = Arc::clone(&self.logged_config_messages);
        let advisory_lints = self.advisory_lints.load(Ordering::Relaxed);
        let config_file = self
            .config_file
            .read()
            .expect("config lock poisoned")
            .clone();
        tokio::spawn(async move {
            let mut requested_generation = generation.load(Ordering::Acquire);
            loop {
                tokio::time::sleep(WORKSPACE_DIAGNOSTIC_DEBOUNCE).await;
                let current_generation = generation.load(Ordering::Acquire);
                if current_generation != requested_generation {
                    requested_generation = current_generation;
                    continue;
                }
                let open_files = documents
                    .read()
                    .expect("document lock poisoned")
                    .keys()
                    .cloned()
                    .collect::<HashSet<_>>();
                let workspace_snapshot = workspace.read().expect("workspace lock poisoned").clone();
                let diagnostic_open_files = open_files.clone();
                let diagnostic_config_file = config_file.clone();
                let (mut publications, config_messages) = tokio::task::spawn_blocking(move || {
                    let mut configs = LintConfigs::default();
                    let publications = workspace_snapshot.lint_diagnostic_publications(
                        advisory_lints,
                        diagnostic_config_file.as_deref(),
                        &diagnostic_open_files,
                        &mut configs,
                    );
                    (publications, configs.messages)
                })
                .await
                .expect("workspace diagnostics task panicked");
                Self::log_config_messages(&client, &logged_config_messages, config_messages).await;

                if generation.load(Ordering::Acquire) == requested_generation {
                    let current_lint_files = publications
                        .iter()
                        .map(|(uri, _)| uri.clone())
                        .collect::<HashSet<_>>();
                    let stale_lint_files = {
                        let published = published_lint_files
                            .read()
                            .expect("published lint lock poisoned");
                        stale_lint_files(&published, &current_lint_files, &open_files)
                    };
                    publications.extend(stale_lint_files.into_iter().map(|uri| (uri, Vec::new())));
                    publications.sort_by(|left, right| left.0.cmp(&right.0));
                    for (uri, diagnostics) in publications {
                        let _publication = diagnostic_publication.lock().await;
                        if generation.load(Ordering::Acquire) != requested_generation {
                            break;
                        }
                        if documents
                            .read()
                            .expect("document lock poisoned")
                            .contains_key(&uri)
                        {
                            continue;
                        }
                        let cleared = diagnostics.is_empty();
                        client
                            .publish_diagnostics(uri.clone(), diagnostics, None)
                            .await;
                        record_lint_publication(
                            &mut published_lint_files
                                .write()
                                .expect("published lint lock poisoned"),
                            uri,
                            cleared,
                        );
                    }
                }

                let current_generation = generation.load(Ordering::Acquire);
                if current_generation != requested_generation {
                    requested_generation = current_generation;
                    continue;
                }
                running.store(false, Ordering::Release);
                if generation.load(Ordering::Acquire) == requested_generation
                    || running.swap(true, Ordering::AcqRel)
                {
                    break;
                }
                requested_generation = generation.load(Ordering::Acquire);
            }
        });
    }

    /// The settings for this document: the config file the client named, or the nearest
    /// `.sqformat.toml` above it. Discovery lives in `sqfmt_lib::config`, so the server and the CLI
    /// find the same file the same way. A config that cannot be read is reported and the defaults
    /// are used, because refusing to format at all is worse than formatting with them.
    async fn discovered_format(&self, uri: &Uri) -> Format {
        let named = self
            .config_file
            .read()
            .expect("config lock poisoned")
            .clone();
        let format = match named {
            Some(path) => FileConfig::read(&path).and_then(|file| file.apply(Format::default())),
            None => match uri
                .to_file_path()
                .and_then(|path| path.parent().map(Path::to_path_buf))
            {
                Some(directory) => sqfmt_lib::config::discover(&directory),
                None => return Format::default(),
            },
        };
        match format {
            Ok(format) => format,
            Err(error) => {
                self.client
                    .log_message(MessageType::ERROR, error.to_string())
                    .await;
                Format::default()
            }
        }
    }

    fn index_open_document(
        &self,
        uri: Uri,
        text: &str,
        symbols: Vec<OwnedDocumentSymbol>,
        semantic: SemanticDocument,
        lint: sqfmt_lint::Analysis,
    ) {
        self.workspace
            .write()
            .expect("workspace lock poisoned")
            .insert_open_document(
                uri,
                IndexedFile::new(text.to_string(), symbols, semantic, lint),
            );
    }

    /// Rescans the workspace folders on a blocking thread, after `update` adjusts them. The scan
    /// works on a snapshot so requests keep being answered meanwhile; open documents then replace
    /// their disk copies, since the editor's text is newer. Returns the number of files scanned.
    async fn rescan_workspace(
        &self,
        update: impl FnOnce(&mut WorkspaceIndex) + Send + 'static,
    ) -> usize {
        update(&mut self.workspace.write().expect("workspace lock poisoned"));
        self.refresh_workspace(true).await
    }

    async fn refresh_workspace(&self, scan_files: bool) -> usize {
        loop {
            let mut snapshot = self
                .workspace
                .read()
                .expect("workspace lock poisoned")
                .clone();
            let revision = snapshot.scan_revision();
            let (scanned, indexed) = tokio::task::spawn_blocking(move || {
                let indexed = if scan_files {
                    snapshot.scan()
                } else {
                    snapshot.rescan_manifests();
                    0
                };
                (snapshot, indexed)
            })
            .await
            .expect("workspace scan task panicked");
            let documents = self.documents.read().expect("document lock poisoned");
            let mut workspace = self.workspace.write().expect("workspace lock poisoned");
            if !workspace.commit_scan(revision, scanned) {
                continue;
            }
            for (uri, document) in documents.iter() {
                workspace.insert_open_document(
                    uri.clone(),
                    IndexedFile::new(
                        document.text.clone(),
                        document.symbols.clone(),
                        document.semantic.clone(),
                        document.lint.clone(),
                    ),
                );
            }
            return indexed;
        }
    }

    fn next_document_generation(&self, uri: &Uri, version: Option<i32>) -> u64 {
        self.workspace_diagnostic_generation
            .fetch_add(1, Ordering::AcqRel);
        let mut generations = self
            .document_generations
            .lock()
            .expect("document generation lock poisoned");
        let generation = generations.entry(uri.clone()).or_default();
        generation.serial += 1;
        generation.pending = true;
        if let Some(version) = version {
            generation.version = version;
        }
        generation.serial
    }

    async fn wait_for_documents(&self) {
        loop {
            let notified = self.document_ready.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pending_file_updates.load(Ordering::Acquire) == 0
                && !self
                    .document_generations
                    .lock()
                    .expect("document generation lock poisoned")
                    .values()
                    .any(|generation| generation.pending)
            {
                return;
            }
            notified.await;
        }
    }

    fn document_generation(&self, uri: &Uri) -> Option<u64> {
        self.document_generations
            .lock()
            .expect("document generation lock poisoned")
            .get(uri)
            .map(|generation| generation.serial)
    }

    async fn update_document(&self, uri: Uri, text: String, version: i32) {
        let generation = self.next_document_generation(&uri, Some(version));
        let analysis_uri = uri.clone();
        let document = tokio::task::spawn_blocking(move || {
            let analysis = analyze_document(&text);
            let local_diagnostics = analysis.diagnostics(&analysis_uri, &text);
            Arc::new(Document {
                analysis_limited: analysis.analysis_limited,
                text,
                symbols: analysis.symbols,
                semantic: analysis.semantic,
                lint: analysis.lint,
                lexical: analysis.lexical,
                local_diagnostics,
                version,
            })
        })
        .await
        .expect("document analysis task panicked");
        {
            let mut generations = self
                .document_generations
                .lock()
                .expect("document generation lock poisoned");
            let current = generations
                .get_mut(&uri)
                .expect("document generation exists");
            if current.serial != generation {
                return;
            }
            self.documents
                .write()
                .expect("document lock poisoned")
                .insert(uri.clone(), Arc::clone(&document));
            self.index_open_document(
                uri,
                &document.text,
                document.symbols.clone(),
                document.semantic.clone(),
                document.lint.clone(),
            );
            current.pending = false;
        }
        self.document_ready.notify_waiters();
        self.schedule_workspace_diagnostics();
        self.publish_open_diagnostics().await;
    }

    async fn reload_disk_document(&self, uri: &Uri) {
        let revision = self
            .workspace
            .write()
            .expect("workspace lock poisoned")
            .begin_file_change(uri);
        let read_uri = uri.clone();
        let indexed = tokio::task::spawn_blocking(move || IndexedFile::read(&read_uri))
            .await
            .expect("disk read task panicked");
        let documents = self.documents.read().expect("document lock poisoned");
        if !documents.contains_key(uri) {
            self.workspace
                .write()
                .expect("workspace lock poisoned")
                .apply_file_change(uri.clone(), revision, indexed.ok());
        }
    }
}

impl LanguageServer for Backend {
    #[allow(deprecated)]
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        let folders = params.workspace_folders.unwrap_or_else(|| {
            params
                .root_uri
                .map(|uri| {
                    let name = uri
                        .to_file_path()
                        .and_then(|path| {
                            path.file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                        })
                        .unwrap_or_else(|| "workspace".to_string());
                    vec![WorkspaceFolder { uri, name }]
                })
                .unwrap_or_default()
        });
        let options = params
            .initialization_options
            .and_then(|value| serde_json::from_value::<InitializationOptions>(value).ok())
            .unwrap_or_default();
        self.provide_formatting
            .store(options.provide_formatting, Ordering::Relaxed);
        self.advisory_lints
            .store(options.advisory_lints, Ordering::Relaxed);
        *self.config_file.write().expect("config lock poisoned") =
            options.config_file.map(PathBuf::from);
        // Only clients that advertise dynamic registration are guaranteed to answer
        // `client/registerCapability`; an unanswered request would leave `initialized` pending.
        self.watch_files.store(
            params
                .capabilities
                .workspace
                .as_ref()
                .and_then(|workspace| workspace.did_change_watched_files.as_ref())
                .and_then(|watched| watched.dynamic_registration)
                .unwrap_or(false),
            Ordering::Relaxed,
        );
        {
            let mut workspace = self.workspace.write().expect("workspace lock poisoned");
            workspace.set_folders(folders);
            workspace.set_api_source_roots(options.api_source_roots);
        }

        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                position_encoding: Some(PositionEncodingKind::UTF16),
                text_document_sync: Some(TextDocumentSyncCapability::Options(
                    TextDocumentSyncOptions {
                        open_close: Some(true),
                        change: Some(TextDocumentSyncKind::FULL),
                        save: Some(TextDocumentSyncSaveOptions::SaveOptions(SaveOptions {
                            include_text: Some(true),
                        })),
                        ..Default::default()
                    },
                )),
                document_formatting_provider: options
                    .provide_formatting
                    .then_some(OneOf::Left(true)),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![".".to_string()]),
                    ..Default::default()
                }),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
                    retrigger_characters: Some(vec![")".to_string()]),
                    ..Default::default()
                }),
                document_symbol_provider: Some(OneOf::Left(true)),
                definition_provider: Some(OneOf::Left(true)),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                references_provider: Some(OneOf::Left(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                })),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            legend: SemanticTokensLegend {
                                token_types: TOKEN_TYPES.to_vec(),
                                token_modifiers: TOKEN_MODIFIERS.to_vec(),
                            },
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                            range: None,
                            work_done_progress_options: WorkDoneProgressOptions::default(),
                        },
                    ),
                ),
                workspace: Some(WorkspaceServerCapabilities {
                    workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                        supported: Some(true),
                        change_notifications: Some(OneOf::Left(true)),
                    }),
                    file_operations: None,
                }),
                ..Default::default()
            },
            server_info: Some(ServerInfo {
                name: "sqformat".to_string(),
                version: Some(env!("CARGO_PKG_VERSION").to_string()),
            }),
            offset_encoding: None,
        })
    }

    async fn initialized(&self, _: InitializedParams) {
        let indexed = self.rescan_workspace(|_| {}).await;
        if self.watch_files.load(Ordering::Relaxed) {
            let registration = Registration {
                id: "sqformat-watch-squirrel-files".to_string(),
                method: "workspace/didChangeWatchedFiles".to_string(),
                register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
                    watchers: vec![
                        FileSystemWatcher {
                            glob_pattern: GlobPattern::String("**/*.{nut,gnut}".to_string()),
                            kind: None,
                        },
                        FileSystemWatcher {
                            glob_pattern: GlobPattern::String("**/mod.json".to_string()),
                            kind: None,
                        },
                        FileSystemWatcher {
                            glob_pattern: GlobPattern::String("**/.sqformat.toml".to_string()),
                            kind: None,
                        },
                    ],
                })
                .ok(),
            };
            if let Err(error) = self.client.register_capability(vec![registration]).await {
                self.client
                    .log_message(
                        MessageType::WARNING,
                        format!("failed to register workspace file watcher: {error}"),
                    )
                    .await;
            }
        } else {
            self.client
                .log_message(
                    MessageType::INFO,
                    "client does not support dynamic file watching; external changes need a restart",
                )
                .await;
        }
        self.client
            .log_message(
                MessageType::INFO,
                format!("sqformat language server initialized ({indexed} files indexed)"),
            )
            .await;
        self.schedule_workspace_diagnostics();
        self.publish_open_diagnostics().await;
    }

    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        self.wait_for_documents().await;
        let uri = params.text_document.uri;
        let document = self
            .documents
            .read()
            .expect("document lock poisoned")
            .get(&uri)
            .cloned();
        let Some(document) = document else {
            return Ok(None);
        };
        let generation = self.document_generation(&uri);
        let token_uri = uri.clone();
        let workspace = self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .clone();
        let tokens = tokio::task::spawn_blocking(move || {
            let kinds = workspace.global_declaration_kinds();
            semantic_tokens(
                &document.text,
                &document.lexical,
                &document.semantic,
                workspace.file_targets(&token_uri),
                &|name| kinds.get(name).copied().flatten(),
            )
        })
        .await
        .expect("semantic token task panicked");
        if self.document_generation(&uri) != generation {
            return Err(tower_lsp_server::jsonrpc::Error::content_modified());
        }
        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data: tokens,
        })))
    }

    async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let document = params.text_document;
        self.update_document(document.uri, document.text, document.version)
            .await;
    }

    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let Some(change) = params.content_changes.into_iter().last() else {
            return;
        };
        self.update_document(
            params.text_document.uri,
            change.text,
            params.text_document.version,
        )
        .await;
    }

    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        if let Some(text) = params.text {
            let uri = params.text_document.uri;
            let version = self
                .document_generations
                .lock()
                .expect("document generation lock poisoned")
                .get(&uri)
                .map_or(0, |generation| generation.version);
            self.update_document(uri, text, version).await;
            return;
        }
        self.schedule_workspace_diagnostics();
        self.publish_open_diagnostics().await;
    }

    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        let uri = params.text_document.uri;
        let generation = self.next_document_generation(&uri, None);
        self.documents
            .write()
            .expect("document lock poisoned")
            .remove(&uri);
        self.reload_disk_document(&uri).await;
        {
            let mut generations = self
                .document_generations
                .lock()
                .expect("document generation lock poisoned");
            let current = generations
                .get_mut(&uri)
                .expect("document generation exists");
            if current.serial != generation {
                return;
            }
            current.pending = false;
        }
        self.document_ready.notify_waiters();
        self.schedule_workspace_diagnostics();
        let _publication = self.diagnostic_publication.lock().await;
        self.client.publish_diagnostics(uri, Vec::new(), None).await;
        drop(_publication);
        self.publish_open_diagnostics().await;
    }

    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        self.wait_for_documents().await;
        if !self.provide_formatting.load(Ordering::Relaxed) {
            return Ok(None);
        }

        let uri = params.text_document.uri;
        let source = self
            .documents
            .read()
            .expect("document lock poisoned")
            .get(&uri)
            .filter(|document| !document.analysis_limited)
            .map(|document| document.text.clone());
        let Some(source) = source else {
            return Ok(None);
        };

        let generation = self.document_generation(&uri);
        let format = self.discovered_format(&uri).await;
        let format_source = source.clone();
        let formatted =
            tokio::task::spawn_blocking(move || sqfmt_lib::format_source(&format_source, format))
                .await
                .expect("formatting task panicked");
        if self.document_generation(&uri) != generation {
            return Err(tower_lsp_server::jsonrpc::Error::content_modified());
        }
        match formatted {
            Ok(formatted) if formatted != source => Ok(Some(vec![TextEdit::new(
                full_document_range(&source),
                formatted,
            )])),
            Ok(_) => Ok(Some(Vec::new())),
            Err(error) => {
                self.client.log_message(MessageType::ERROR, error).await;
                Ok(None)
            }
        }
    }

    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        self.wait_for_documents().await;
        let document = self
            .documents
            .read()
            .expect("document lock poisoned")
            .get(&params.text_document.uri)
            .map(|document| (document.text.clone(), document.symbols.clone()));
        Ok(document.map(|(source, symbols)| {
            DocumentSymbolResponse::Nested(
                symbols
                    .into_iter()
                    .map(|symbol| symbol.into_lsp(&source))
                    .collect(),
            )
        }))
    }

    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<WorkspaceSymbolResponse>> {
        self.wait_for_documents().await;
        let symbols = self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .query(&params.query, 100);
        Ok(Some(WorkspaceSymbolResponse::Nested(symbols)))
    }

    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        self.wait_for_documents().await;
        let uri = params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let source = self
            .documents
            .read()
            .expect("document lock poisoned")
            .get(&uri)
            .map(|document| document.text.clone());
        let Some(source) = source else {
            return Ok(None);
        };
        let Some(offset) = offset_at(&source, position) else {
            return Ok(None);
        };
        if let Some((semantic, receiver)) = member_completion_probe(&source, offset) {
            let workspace = self.workspace.read().expect("workspace lock poisoned");
            let Some(owner) =
                workspace.resolve_value_owner_with_document(&uri, &semantic, &receiver)
            else {
                return Ok(Some(CompletionResponse::Array(Vec::new())));
            };
            let targets = semantic
                .targets_at(offset)
                .intersection(workspace.file_targets(&uri));
            let mut names = HashSet::new();
            let items = workspace
                .members_for_type_at_with_document(&owner, Some(&uri), Some(&semantic), offset)
                .into_iter()
                .filter(|member| member.targets.compatible_with(targets))
                .filter(|member| names.insert(member.name.clone()))
                .map(member_completion_item)
                .collect();
            return Ok(Some(CompletionResponse::Array(items)));
        }
        let file_targets = self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .file_targets(&uri);
        let (mut items, mut names, targets) = {
            let documents = self.documents.read().expect("document lock poisoned");
            let Some(document) = documents.get(&uri) else {
                return Ok(None);
            };
            let Some(offset) = offset_at(&document.text, position) else {
                return Ok(None);
            };
            if completion_follows_dot(&document.text, offset) {
                let Some(reference) =
                    document
                        .semantic
                        .member_references
                        .iter()
                        .find(|reference| {
                            reference.range.start <= offset && offset <= reference.range.end
                        })
                else {
                    return Ok(Some(CompletionResponse::Array(Vec::new())));
                };
                let workspace = self.workspace.read().expect("workspace lock poisoned");
                let Some(owner) = workspace.resolve_value_owner(&uri, &reference.receiver) else {
                    return Ok(Some(CompletionResponse::Array(Vec::new())));
                };
                let targets = document
                    .semantic
                    .targets_at(offset)
                    .intersection(file_targets);
                let mut names = HashSet::new();
                let items = workspace
                    .members_for_type_at_with_document(&owner, Some(&uri), None, offset)
                    .into_iter()
                    .filter(|member| member.targets.compatible_with(targets))
                    .filter(|member| names.insert(member.name.clone()))
                    .map(member_completion_item)
                    .collect();
                return Ok(Some(CompletionResponse::Array(items)));
            }

            let targets = document
                .semantic
                .targets_at(offset)
                .intersection(file_targets);
            let mut names = HashSet::new();
            let items = document
                .semantic
                .visible_declarations(offset)
                .into_iter()
                .filter(|declaration| declaration.targets.compatible_with(targets))
                .filter(|declaration| names.insert(declaration.name.clone()))
                .map(|declaration| completion_item(declaration, "0"))
                .collect::<Vec<_>>();
            (items, names, targets)
        };

        let globals = self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .globals();
        for declarations in globals.chunk_by(|left, right| left.name == right.name) {
            let declaration = &declarations[0];
            if !declarations
                .iter()
                .any(|declaration| declaration.targets.compatible_with(targets))
            {
                continue;
            }
            if names.insert(declaration.name.clone()) {
                let sort_text = format!("1{}", declaration.name);
                let mut details = declarations
                    .iter()
                    .map(|declaration| declaration.detail.as_str())
                    .collect::<Vec<_>>();
                details.dedup();
                items.push(CompletionItem {
                    label: declaration.name.clone(),
                    kind: Some(completion_kind(declaration.kind)),
                    detail: Some(details.join("\n")),
                    documentation: Some(completion_documentation(&details.join("\n\n"))),
                    sort_text: Some(sort_text),
                    ..Default::default()
                });
            }
        }
        Ok(Some(CompletionResponse::Array(items)))
    }

    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        self.wait_for_documents().await;
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let (source, cached_semantic) = {
            let documents = self.documents.read().expect("document lock poisoned");
            let Some(document) = documents.get(&uri) else {
                return Ok(None);
            };
            (document.text.clone(), document.semantic.clone())
        };
        let Some(offset) = offset_at(&source, position) else {
            return Ok(None);
        };
        let Some((semantic, call)) = cached_semantic
            .call_at(offset)
            .cloned()
            .map(|call| (cached_semantic, call))
            .or_else(|| signature_help_probe(&source, offset))
        else {
            return Ok(None);
        };
        let signatures = self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .callable_signatures_with_document(&uri, &semantic, &call.callable);
        if signatures.is_empty() {
            return Ok(None);
        }
        let active_signature = params
            .context
            .and_then(|context| context.active_signature_help)
            .and_then(|help| help.active_signature)
            .filter(|index| (*index as usize) < signatures.len())
            .unwrap_or(0);
        let signature = &signatures[active_signature as usize];
        let active_parameter = active_parameter(&call, offset, signature);
        Ok(Some(SignatureHelp {
            signatures: signatures
                .into_iter()
                .map(|signature| SignatureInformation {
                    label: signature.label,
                    documentation: None,
                    parameters: Some(
                        signature
                            .parameters
                            .into_iter()
                            .map(|parameter| ParameterInformation {
                                label: ParameterLabel::Simple(parameter.label),
                                documentation: None,
                            })
                            .collect(),
                    ),
                    active_parameter: None,
                })
                .collect(),
            active_signature: Some(active_signature),
            active_parameter,
        }))
    }

    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        self.wait_for_documents().await;
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let file_targets = self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .file_targets(&uri);
        let target = {
            let documents = self.documents.read().expect("document lock poisoned");
            let Some(document) = documents.get(&uri) else {
                return Ok(None);
            };
            let Some(offset) = offset_at(&document.text, position) else {
                return Ok(None);
            };

            let targets = document
                .semantic
                .targets_at(offset)
                .intersection(file_targets);
            if let Some(member) = resolve_member(document, position) {
                Some(DefinitionTarget::Member(member))
            } else if let Some(declaration) = document.semantic.declaration_at(offset) {
                Some(DefinitionTarget::Location(location_for_range(
                    uri.clone(),
                    &document.text,
                    declaration.range.clone(),
                )))
            } else if let Some(reference) = document.semantic.reference_at(offset) {
                match &reference.target {
                    Some(range) => Some(DefinitionTarget::Location(location_for_range(
                        uri.clone(),
                        &document.text,
                        range.clone(),
                    ))),
                    None => Some(DefinitionTarget::Workspace(reference.name.clone(), targets)),
                }
            } else {
                None
            }
        };

        match target {
            Some(DefinitionTarget::Location(location)) => {
                Ok(Some(GotoDefinitionResponse::Scalar(location)))
            }
            Some(DefinitionTarget::Workspace(name, targets)) => {
                let locations = self
                    .workspace
                    .read()
                    .expect("workspace lock poisoned")
                    .definitions(&name, targets);
                match locations.as_slice() {
                    [] => Ok(None),
                    [location] => Ok(Some(GotoDefinitionResponse::Scalar(location.clone()))),
                    _ => Ok(Some(GotoDefinitionResponse::Array(locations))),
                }
            }
            Some(DefinitionTarget::Member(member)) => {
                let workspace = self.workspace.read().expect("workspace lock poisoned");
                let Some(owner) = member_owner(&workspace, &uri, &member.owner, &member.name)
                else {
                    return Ok(None);
                };
                let locations = workspace
                    .member_declarations_for_type(&owner, &member.name)
                    .into_iter()
                    .map(|member| Location::new(member.uri, member.range))
                    .collect::<Vec<_>>();
                match locations.as_slice() {
                    [] => Ok(None),
                    [location] => Ok(Some(GotoDefinitionResponse::Scalar(location.clone()))),
                    _ => Ok(Some(GotoDefinitionResponse::Array(locations))),
                }
            }
            None => Ok(None),
        }
    }

    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        self.wait_for_documents().await;
        let uri = params.text_document_position_params.text_document.uri;
        let position = params.text_document_position_params.position;
        let member = {
            let documents = self.documents.read().expect("document lock poisoned");
            let Some(document) = documents.get(&uri) else {
                return Ok(None);
            };
            resolve_member(document, position)
        };
        if let Some(member) = member {
            let workspace = self.workspace.read().expect("workspace lock poisoned");
            let Some(owner) = member_owner(&workspace, &uri, &member.owner, &member.name) else {
                return Ok(None);
            };
            let mut details = workspace
                .member_declarations_for_type(&owner, &member.name)
                .into_iter()
                .map(|member| member.detail)
                .collect::<Vec<_>>();
            details.dedup();
            if details.is_empty() {
                return Ok(None);
            }
            return Ok(Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: details
                        .into_iter()
                        .map(|detail| format!("```squirrel\n{detail}\n```"))
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                }),
                range: Some(member.selection),
            }));
        }

        let resolved = {
            let documents = self.documents.read().expect("document lock poisoned");
            let document = documents.get(&uri).expect("document remained open");
            resolve_symbol(document, position)
        };
        let Some(resolved) = resolved else {
            return Ok(None);
        };

        let details = match &resolved.target {
            SymbolTarget::Local(range) => {
                let documents = self.documents.read().expect("document lock poisoned");
                let document = documents.get(&uri).expect("document remained open");
                document
                    .semantic
                    .declaration_for_range(range)
                    .map(|declaration| vec![declaration.detail.clone()])
                    .unwrap_or_default()
            }
            SymbolTarget::Global(name) => self
                .workspace
                .read()
                .expect("workspace lock poisoned")
                .global_declarations(name)
                .into_iter()
                .map(|declaration| declaration.detail)
                .collect(),
        };
        let mut details = details;
        details.dedup();
        if details.is_empty() {
            return Ok(None);
        }

        let value = details
            .into_iter()
            .map(|detail| format!("```squirrel\n{detail}\n```"))
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value,
            }),
            range: Some(resolved.selection),
        }))
    }

    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        self.wait_for_documents().await;
        let uri = params.text_document_position.text_document.uri;
        let position = params.text_document_position.position;
        let member = {
            let documents = self.documents.read().expect("document lock poisoned");
            let Some(document) = documents.get(&uri) else {
                return Ok(None);
            };
            resolve_member(document, position)
        };
        if let Some(member) = member {
            let workspace = self.workspace.read().expect("workspace lock poisoned");
            let Some(owner) = member_owner(&workspace, &uri, &member.owner, &member.name) else {
                return Ok(None);
            };
            let locations = workspace
                .member_occurrences_for_type(&owner, &member.name)
                .into_iter()
                .filter(|occurrence| params.context.include_declaration || !occurrence.declaration)
                .map(|occurrence| Location::new(occurrence.uri, occurrence.range))
                .collect();
            return Ok(Some(locations));
        }

        let resolved = {
            let documents = self.documents.read().expect("document lock poisoned");
            let document = documents.get(&uri).expect("document remained open");
            resolve_symbol(document, position)
        };

        let Some(resolved) = resolved else {
            return Ok(None);
        };
        match resolved.target {
            SymbolTarget::Local(declaration) => {
                let documents = self.documents.read().expect("document lock poisoned");
                let document = documents.get(&uri).expect("document remained open");
                let mut locations = document
                    .semantic
                    .local_references(&declaration)
                    .into_iter()
                    .map(|range| location_for_range(uri.clone(), &document.text, range))
                    .collect::<Vec<_>>();
                if params.context.include_declaration {
                    locations.insert(0, location_for_range(uri, &document.text, declaration));
                }
                Ok(Some(locations))
            }
            SymbolTarget::Global(name) => {
                let locations = self
                    .workspace
                    .read()
                    .expect("workspace lock poisoned")
                    .global_occurrences(&name)
                    .into_iter()
                    .filter(|occurrence| {
                        params.context.include_declaration || !occurrence.declaration
                    })
                    .map(|occurrence| Location::new(occurrence.uri, occurrence.range))
                    .collect();
                Ok(Some(locations))
            }
        }
    }

    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        self.wait_for_documents().await;
        if self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .is_api_file(&params.text_document.uri)
        {
            return Ok(None);
        }
        let member = {
            let documents = self.documents.read().expect("document lock poisoned");
            let Some(document) = documents.get(&params.text_document.uri) else {
                return Ok(None);
            };
            resolve_member(document, params.position)
        };
        if let Some(member) = member {
            let workspace = self.workspace.read().expect("workspace lock poisoned");
            let Some(owner) = member_owner(
                &workspace,
                &params.text_document.uri,
                &member.owner,
                &member.name,
            ) else {
                return Ok(None);
            };
            let declarations = workspace.member_declarations_for_type(&owner, &member.name);
            if declarations.len() != 1
                || workspace.is_api_file(&declarations[0].uri)
                || workspace
                    .member_occurrences_for_type(&owner, &member.name)
                    .iter()
                    .any(|occurrence| workspace.is_api_file(&occurrence.uri))
            {
                return Ok(None);
            }
            return Ok(Some(PrepareRenameResponse::RangeWithPlaceholder {
                range: member.selection,
                placeholder: member.name,
            }));
        }

        let resolved = {
            let documents = self.documents.read().expect("document lock poisoned");
            let document = documents
                .get(&params.text_document.uri)
                .expect("document remained open");
            resolve_symbol(document, params.position)
        };
        let Some(resolved) = resolved else {
            return Ok(None);
        };

        if let SymbolTarget::Global(name) = &resolved.target {
            let workspace = self.workspace.read().expect("workspace lock poisoned");
            let declaration_count = workspace
                .global_occurrences(name)
                .into_iter()
                .filter(|occurrence| {
                    occurrence.declaration && !workspace.is_api_file(&occurrence.uri)
                })
                .count();
            let has_api_occurrence = workspace
                .global_occurrences(name)
                .iter()
                .any(|occurrence| workspace.is_api_file(&occurrence.uri));
            if declaration_count == 0 || has_api_occurrence {
                return Ok(None);
            }
        }

        Ok(Some(PrepareRenameResponse::RangeWithPlaceholder {
            range: resolved.selection,
            placeholder: resolved.name,
        }))
    }

    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        self.wait_for_documents().await;
        if !is_valid_identifier(&params.new_name) {
            return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                "new name must be a valid non-keyword Squirrel identifier",
            ));
        }

        let uri = params.text_document_position.text_document.uri;
        if self
            .workspace
            .read()
            .expect("workspace lock poisoned")
            .is_api_file(&uri)
        {
            return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                "cannot rename symbols in an API source root",
            ));
        }
        let mut changes = HashMap::<Uri, Vec<TextEdit>>::new();
        let member = {
            let documents = self.documents.read().expect("document lock poisoned");
            let Some(document) = documents.get(&uri) else {
                return Ok(None);
            };
            resolve_member(document, params.text_document_position.position)
        };
        if let Some(member) = member {
            let workspace = self.workspace.read().expect("workspace lock poisoned");
            let Some(owner) = member_owner(&workspace, &uri, &member.owner, &member.name) else {
                return Ok(None);
            };
            let declarations = workspace.member_declarations_for_type(&owner, &member.name);
            if declarations.len() != 1 {
                return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                    "cannot rename an ambiguous member",
                ));
            }
            if workspace.is_api_file(&declarations[0].uri) {
                return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                    "cannot rename a member declared in an API source root",
                ));
            }
            if workspace
                .member_occurrences_for_type(&owner, &member.name)
                .iter()
                .any(|occurrence| workspace.is_api_file(&occurrence.uri))
            {
                return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                    "cannot rename a member referenced from an API source root",
                ));
            }
            if member.name != params.new_name
                && !workspace
                    .member_declarations_for_type(&owner, &params.new_name)
                    .is_empty()
            {
                return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                    "new name conflicts with an existing member",
                ));
            }
            for occurrence in workspace.member_occurrences_for_type(&owner, &member.name) {
                if workspace.is_api_file(&occurrence.uri) {
                    continue;
                }
                changes
                    .entry(occurrence.uri)
                    .or_default()
                    .push(TextEdit::new(occurrence.range, params.new_name.clone()));
            }
            drop(workspace);
            for edits in changes.values_mut() {
                edits.sort_by_key(|edit| Reverse(edit.range.start));
            }
            return Ok(Some(WorkspaceEdit {
                changes: Some(changes),
                ..Default::default()
            }));
        }

        let resolved = {
            let documents = self.documents.read().expect("document lock poisoned");
            let document = documents.get(&uri).expect("document remained open");
            resolve_symbol(document, params.text_document_position.position)
        };
        let Some(resolved) = resolved else {
            return Ok(None);
        };

        match resolved.target {
            SymbolTarget::Local(declaration) => {
                let documents = self.documents.read().expect("document lock poisoned");
                let document = documents.get(&uri).expect("document remained open");
                if resolved.name != params.new_name
                    && !local_rename_is_safe(
                        &document.text,
                        &document.semantic,
                        &declaration,
                        &params.new_name,
                    )
                {
                    return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                        "new name conflicts with an existing declaration or captures a reference",
                    ));
                }
                let edits = changes.entry(uri).or_default();
                edits.push(TextEdit::new(
                    lsp_range(&document.text, declaration.clone()),
                    params.new_name.clone(),
                ));
                edits.extend(
                    document
                        .semantic
                        .local_references(&declaration)
                        .into_iter()
                        .map(|range| {
                            TextEdit::new(lsp_range(&document.text, range), params.new_name.clone())
                        }),
                );
            }
            SymbolTarget::Global(name) => {
                let workspace = self.workspace.read().expect("workspace lock poisoned");
                let occurrences = workspace.global_occurrences(&name);
                if occurrences
                    .iter()
                    .any(|occurrence| workspace.is_api_file(&occurrence.uri))
                {
                    return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                        "cannot rename a symbol referenced from an API source root",
                    ));
                }
                if occurrences
                    .iter()
                    .filter(|occurrence| {
                        occurrence.declaration && !workspace.is_api_file(&occurrence.uri)
                    })
                    .count()
                    == 0
                {
                    return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                        "cannot rename an unresolved global symbol",
                    ));
                }
                if name != params.new_name
                    && workspace.global_rename_conflicts(&name, &params.new_name)
                {
                    return Err(tower_lsp_server::jsonrpc::Error::invalid_params(
                        "new name conflicts with an existing declaration or captures a reference",
                    ));
                }
                for occurrence in occurrences {
                    if workspace.is_api_file(&occurrence.uri) {
                        continue;
                    }
                    changes
                        .entry(occurrence.uri)
                        .or_default()
                        .push(TextEdit::new(occurrence.range, params.new_name.clone()));
                }
            }
        }

        for edits in changes.values_mut() {
            edits.sort_by_key(|edit| Reverse(edit.range.start));
        }
        Ok(Some(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }))
    }

    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        self.workspace_diagnostic_generation
            .fetch_add(1, Ordering::AcqRel);
        self.pending_file_updates.fetch_add(1, Ordering::AcqRel);
        let open_documents: Vec<_> = self
            .documents
            .read()
            .expect("document lock poisoned")
            .keys()
            .cloned()
            .collect();
        let mut manifests_changed = false;
        let changes = {
            let mut workspace = self.workspace.write().expect("workspace lock poisoned");
            let mut changes = Vec::new();
            for change in params.changes {
                if change.uri.path().as_str().ends_with("mod.json") {
                    manifests_changed = true;
                    continue;
                }
                if change
                    .uri
                    .path()
                    .as_str()
                    .ends_with(sqfmt_lib::config::CONFIG_FILE_NAME)
                {
                    // Settings are reread on every pass; forget what was logged so a config
                    // that is still broken after the edit is reported again.
                    self.logged_config_messages
                        .lock()
                        .expect("config message lock poisoned")
                        .clear();
                    continue;
                }
                if open_documents.contains(&change.uri) {
                    continue;
                }
                let revision = workspace.begin_file_change(&change.uri);
                changes.push((change, revision));
            }
            changes
        };
        let changes = tokio::task::spawn_blocking(move || {
            changes
                .into_iter()
                .map(|(change, revision)| {
                    let result = if change.typ == FileChangeType::DELETED {
                        Ok(None)
                    } else {
                        IndexedFile::read(&change.uri).map(Some)
                    };
                    (change.uri, revision, result)
                })
                .collect::<Vec<_>>()
        })
        .await
        .expect("watched file task panicked");
        let mut errors = Vec::new();
        {
            let documents = self.documents.read().expect("document lock poisoned");
            let mut workspace = self.workspace.write().expect("workspace lock poisoned");
            for (uri, revision, result) in changes {
                if documents.contains_key(&uri) {
                    continue;
                }
                let (file, error) = match result {
                    Ok(file) => (file, None),
                    Err(error) => (
                        None,
                        Some(format!(
                            "failed to index {}: {error}; removed stale index entry",
                            uri.as_str()
                        )),
                    ),
                };
                if workspace.apply_file_change(uri, revision, file)
                    && let Some(error) = error
                {
                    errors.push(error);
                }
            }
        }
        for error in errors {
            self.client.log_message(MessageType::WARNING, error).await;
        }
        if manifests_changed {
            self.refresh_workspace(false).await;
        }
        self.pending_file_updates.fetch_sub(1, Ordering::AcqRel);
        self.document_ready.notify_waiters();
        self.schedule_workspace_diagnostics();
        self.publish_open_diagnostics().await;
    }

    async fn did_change_workspace_folders(&self, params: DidChangeWorkspaceFoldersParams) {
        self.rescan_workspace(move |workspace| {
            workspace.remove_folders(&params.event.removed);
            workspace.add_folders(params.event.added);
        })
        .await;
        self.schedule_workspace_diagnostics();
        self.publish_open_diagnostics().await;
    }
}

enum DefinitionTarget {
    Location(Location),
    Workspace(String, VmTargets),
    Member(ResolvedMember),
}

fn location_for_range(uri: Uri, source: &str, range: std::ops::Range<usize>) -> Location {
    Location::new(
        uri,
        tower_lsp_server::ls_types::Range::new(
            sqformat_lsp::position_at(source, range.start),
            sqformat_lsp::position_at(source, range.end),
        ),
    )
}

fn lsp_range(source: &str, range: std::ops::Range<usize>) -> Range {
    Range::new(
        sqformat_lsp::position_at(source, range.start),
        sqformat_lsp::position_at(source, range.end),
    )
}

fn stale_lint_files(
    published: &HashSet<Uri>,
    current: &HashSet<Uri>,
    open: &HashSet<Uri>,
) -> Vec<Uri> {
    published
        .difference(current)
        .filter(|uri| !open.contains(*uri))
        .cloned()
        .collect()
}

fn record_lint_publication(published: &mut HashSet<Uri>, uri: Uri, cleared: bool) {
    if cleared {
        published.remove(&uri);
    } else {
        published.insert(uri);
    }
}

fn local_rename_is_safe(
    source: &str,
    semantic: &SemanticDocument,
    declaration: &std::ops::Range<usize>,
    new_name: &str,
) -> bool {
    let mut edits = semantic.local_references(declaration);
    edits.push(declaration.clone());
    edits.sort_by_key(|range| range.start);

    let mut renamed = String::with_capacity(source.len());
    let mut mapped_edits = Vec::with_capacity(edits.len());
    let mut cursor = 0;
    for range in &edits {
        if range.start < cursor || range.end > source.len() {
            return false;
        }
        renamed.push_str(&source[cursor..range.start]);
        let mapped_start = renamed.len();
        renamed.push_str(new_name);
        mapped_edits.push((range.clone(), mapped_start..renamed.len()));
        cursor = range.end;
    }
    renamed.push_str(&source[cursor..]);

    let Some(mapped_declaration) = mapped_edits
        .iter()
        .find(|(original, _)| original == declaration)
        .map(|(_, mapped)| mapped.clone())
    else {
        return false;
    };
    let renamed_semantic = semantic_document(&renamed);
    if renamed_semantic.duplicates.iter().any(|duplicate| {
        duplicate.range == mapped_declaration || duplicate.previous == mapped_declaration
    }) {
        return false;
    }

    for (_, mapped) in &mapped_edits {
        if *mapped == mapped_declaration {
            continue;
        }
        if !renamed_semantic.references.iter().any(|reference| {
            reference.range == *mapped && reference.target.as_ref() == Some(&mapped_declaration)
        }) {
            return false;
        }
    }

    semantic
        .references
        .iter()
        .filter(|reference| reference.name == new_name)
        .all(|reference| {
            let shift = mapped_edits
                .iter()
                .filter(|(original, _)| original.end <= reference.range.start)
                .map(|(original, mapped)| mapped.len() as isize - original.len() as isize)
                .sum::<isize>();
            let mapped_start = reference.range.start.checked_add_signed(shift);
            let mapped_end = reference.range.end.checked_add_signed(shift);
            let Some(mapped_range) = mapped_start.zip(mapped_end).map(|(start, end)| start..end)
            else {
                return false;
            };
            renamed_semantic
                .references
                .iter()
                .find(|renamed_reference| renamed_reference.range == mapped_range)
                .is_some_and(|renamed_reference| {
                    renamed_reference.target.as_ref() != Some(&mapped_declaration)
                })
        })
}

fn completion_item(declaration: &OwnedDeclaration, sort_prefix: &str) -> CompletionItem {
    CompletionItem {
        label: declaration.name.clone(),
        kind: Some(completion_kind(declaration.kind)),
        detail: Some(declaration.detail.clone()),
        documentation: Some(completion_documentation(&declaration.detail)),
        sort_text: Some(format!("{sort_prefix}{}", declaration.name)),
        ..Default::default()
    }
}

fn member_completion_item(member: workspace::WorkspaceMember) -> CompletionItem {
    CompletionItem {
        label: member.name.clone(),
        kind: Some(completion_kind(member.kind)),
        detail: Some(member.detail.clone()),
        documentation: Some(completion_documentation(&member.detail)),
        sort_text: Some(format!("0{}", member.name)),
        ..Default::default()
    }
}

fn completion_kind(kind: DeclarationKind) -> CompletionItemKind {
    match kind {
        DeclarationKind::Function => CompletionItemKind::FUNCTION,
        DeclarationKind::Constructor => CompletionItemKind::CONSTRUCTOR,
        DeclarationKind::Class => CompletionItemKind::CLASS,
        DeclarationKind::Constant => CompletionItemKind::CONSTANT,
        DeclarationKind::Enum => CompletionItemKind::ENUM,
        DeclarationKind::Struct => CompletionItemKind::STRUCT,
        DeclarationKind::Type => CompletionItemKind::TYPE_PARAMETER,
        DeclarationKind::Variable | DeclarationKind::Parameter => CompletionItemKind::VARIABLE,
        DeclarationKind::Field => CompletionItemKind::FIELD,
        DeclarationKind::Method => CompletionItemKind::METHOD,
    }
}

fn completion_documentation(detail: &str) -> Documentation {
    Documentation::MarkupContent(MarkupContent {
        kind: MarkupKind::Markdown,
        value: format!("```squirrel\n{detail}\n```"),
    })
}

fn completion_follows_dot(source: &str, offset: usize) -> bool {
    let before = &source[..offset];
    let prefix_start = before
        .char_indices()
        .rev()
        .find(|(_, character)| !character.is_alphanumeric() && *character != '_')
        .map_or(0, |(index, character)| index + character.len_utf8());
    source[..prefix_start].trim_end().ends_with('.')
}

fn member_completion_probe(
    source: &str,
    offset: usize,
) -> Option<(SemanticDocument, sqformat_lsp::ValueSource)> {
    let before = &source[..offset];
    let prefix_start = before
        .char_indices()
        .rev()
        .find(|(_, character)| !character.is_alphanumeric() && *character != '_')
        .map_or(0, |(index, character)| index + character.len_utf8());
    if !source[..prefix_start].trim_end().ends_with('.') {
        return None;
    }

    let original_len = offset - prefix_start;
    let mut sentinel = "__sqformat_completion".to_string();
    while source.contains(&sentinel) {
        sentinel.push('_');
    }
    let mut probe = source.to_string();
    if original_len == 0 {
        probe.insert_str(offset, &sentinel);
    } else {
        probe.replace_range(prefix_start..offset, &sentinel);
    }
    let semantic = semantic_document(&probe);
    let sentinel_range = prefix_start..prefix_start + sentinel.len();
    let reference = semantic
        .member_references
        .iter()
        .find(|reference| reference.range == sentinel_range && reference.name == sentinel)?;
    Some((semantic.clone(), reference.receiver.clone()))
}

fn signature_help_probe(
    source: &str,
    offset: usize,
) -> Option<(SemanticDocument, sqformat_lsp::OwnedCall)> {
    let mut sentinel = "__sqformat_signature".to_string();
    while source.contains(&sentinel) {
        sentinel.push('_');
    }
    for close_count in 1..=32 {
        let mut probe = source.to_string();
        let suffix = format!("{sentinel}{}", ")".repeat(close_count));
        probe.insert_str(offset, &suffix);
        let semantic = semantic_document(&probe);
        if semantic.declarations.is_empty() && semantic.calls.is_empty() {
            continue;
        }
        if let Some(call) = semantic.call_at(offset).cloned() {
            return Some((semantic, call));
        }
    }
    None
}

fn active_parameter(
    call: &sqformat_lsp::OwnedCall,
    offset: usize,
    signature: &sqformat_lsp::OwnedSignature,
) -> Option<u32> {
    if signature.parameters.is_empty() {
        return None;
    }
    let raw = call
        .commas
        .iter()
        .filter(|comma| comma.end <= offset)
        .count();
    let last = signature.parameters.len() - 1;
    Some(raw.min(last) as u32)
}

struct ResolvedSymbol {
    name: String,
    selection: Range,
    target: SymbolTarget,
}

struct ResolvedMember {
    name: String,
    selection: Range,
    owner: MemberOwner,
}

enum MemberOwner {
    Known(TypeIdentity),
    Receiver(sqformat_lsp::ValueSource),
}

enum SymbolTarget {
    Local(std::ops::Range<usize>),
    Global(String),
}

fn resolve_symbol(document: &Document, position: Position) -> Option<ResolvedSymbol> {
    let offset = offset_at(&document.text, position)?;
    if let Some(declaration) = document.semantic.declaration_at(offset) {
        let target = if declaration.is_global {
            SymbolTarget::Global(declaration.name.clone())
        } else {
            SymbolTarget::Local(declaration.range.clone())
        };
        return Some(ResolvedSymbol {
            name: declaration.name.clone(),
            selection: lsp_range(&document.text, declaration.range.clone()),
            target,
        });
    }

    let reference = document.semantic.reference_at(offset)?;
    let target = match &reference.target {
        Some(range) => match document.semantic.declaration_for_range(range) {
            Some(declaration) if declaration.is_global => {
                SymbolTarget::Global(declaration.name.clone())
            }
            _ => SymbolTarget::Local(range.clone()),
        },
        None => SymbolTarget::Global(reference.name.clone()),
    };
    Some(ResolvedSymbol {
        name: reference.name.clone(),
        selection: lsp_range(&document.text, reference.range.clone()),
        target,
    })
}

fn resolve_member(document: &Document, position: Position) -> Option<ResolvedMember> {
    let offset = offset_at(&document.text, position)?;
    if let Some(reference) = document.semantic.member_reference_at(offset) {
        return Some(ResolvedMember {
            name: reference.name.clone(),
            selection: lsp_range(&document.text, reference.range.clone()),
            owner: MemberOwner::Receiver(reference.receiver.clone()),
        });
    }

    if let Some(declaration) = document.semantic.declaration_at(offset)
        && let Some(owner) = &declaration.owner
    {
        return Some(ResolvedMember {
            name: declaration.name.clone(),
            selection: lsp_range(&document.text, declaration.range.clone()),
            owner: MemberOwner::Known(owner.clone()),
        });
    }

    let reference = document.semantic.reference_at(offset)?;
    let declaration = reference
        .target
        .as_ref()
        .and_then(|target| document.semantic.declaration_for_range(target))?;
    Some(ResolvedMember {
        name: reference.name.clone(),
        selection: lsp_range(&document.text, reference.range.clone()),
        owner: MemberOwner::Known(declaration.owner.clone()?),
    })
}

fn member_owner(
    workspace: &WorkspaceIndex,
    uri: &Uri,
    owner: &MemberOwner,
    name: &str,
) -> Option<ResolvedType> {
    let receiver = match owner {
        MemberOwner::Known(owner) => workspace.resolve_type_identity(uri, owner),
        MemberOwner::Receiver(receiver) => workspace.resolve_value_owner(uri, receiver),
    }?;
    workspace.member_owner_for_type(&receiver, name)
}

fn main() {
    // Both async workers and spawn_blocking workers need room for the parser's recursive AST
    // traversals. The token-level depth limit bounds hostile inputs before those traversals.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .thread_stack_size(64 * 1024 * 1024)
        .max_blocking_threads(16)
        .build()
        .expect("failed to build language server runtime");
    runtime.block_on(async {
        tokio::spawn(run_server())
            .await
            .expect("language server task panicked");
    });
}

async fn run_server() {
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let (service, socket) = LspService::new(Backend::new);
    Server::new(stdin, stdout, socket).serve(service).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(name: &str) -> Uri {
        Uri::from_file_path(format!("/project/{name}.nut")).expect("absolute path")
    }

    fn index_file(workspace: &mut WorkspaceIndex, uri: Uri, source: &str) {
        let analysis = analyze_document(source);
        workspace.insert(
            uri,
            IndexedFile::new(
                source.to_string(),
                analysis.symbols,
                analysis.semantic,
                analysis.lint,
            ),
        );
    }

    fn local_rename(source: &str, old_name: &str, new_name: &str) -> bool {
        let semantic = semantic_document(source);
        let declaration = semantic
            .declarations_named(old_name)
            .find(|declaration| !declaration.file_scope)
            .expect("local declaration");
        local_rename_is_safe(source, &semantic, &declaration.range, new_name)
    }

    #[test]
    fn interrupted_diagnostic_clears_remain_pending() {
        let first = uri("first");
        let second = uri("second");
        let mut published = HashSet::from([first.clone(), second.clone()]);
        let stale = stale_lint_files(&published, &HashSet::new(), &HashSet::new());

        assert_eq!(stale.len(), 2);
        record_lint_publication(&mut published, first, true);

        assert_eq!(published, HashSet::from([second]));
    }

    #[test]
    fn local_rename_rejects_same_scope_collision() {
        let source = concat!(
            "void function Example() {\n",
            "\tlocal original = 1\n",
            "\tlocal occupied = 2\n",
            "\tprintt( original )\n",
            "}\n",
        );

        assert!(!local_rename(source, "original", "occupied"));
    }

    #[test]
    fn local_rename_rejects_capture_by_intervening_binding() {
        let source = concat!(
            "void function Example() {\n",
            "\tlocal original = 1\n",
            "\t{\n",
            "\t\tlocal occupied = 2\n",
            "\t\tprintt( original )\n",
            "\t}\n",
            "}\n",
        );

        assert!(!local_rename(source, "original", "occupied"));
    }

    #[test]
    fn local_rename_rejects_capture_of_existing_reference() {
        let source = concat!(
            "void function Example() {\n",
            "\tlocal original = 1\n",
            "\tprintt( occupied )\n",
            "\tprintt( original )\n",
            "}\n",
        );

        assert!(!local_rename(source, "original", "occupied"));
    }

    #[test]
    fn local_rename_allows_unaffected_nested_binding() {
        let source = concat!(
            "void function Example() {\n",
            "\tlocal original = 1\n",
            "\t{ local occupied = 2 }\n",
            "\tprintt( original )\n",
            "}\n",
        );

        assert!(local_rename(source, "original", "occupied"));
    }

    #[test]
    fn global_rename_rejects_global_declaration_collision() {
        let source = concat!(
            "global function Original\n",
            "global function Occupied\n",
            "void function Original() {}\n",
            "void function Occupied() {}\n",
        );
        let mut workspace = WorkspaceIndex::default();
        index_file(&mut workspace, uri("globals"), source);

        assert!(workspace.global_rename_conflicts("Original", "Occupied"));
    }

    #[test]
    fn global_rename_rejects_capture_by_intervening_local() {
        let source = concat!(
            "global function Original\n",
            "void function Original() {}\n",
            "void function Use() {\n",
            "\tlocal Occupied = 1\n",
            "\t{ Original() }\n",
            "}\n",
        );
        let mut workspace = WorkspaceIndex::default();
        index_file(&mut workspace, uri("capture"), source);

        assert!(workspace.global_rename_conflicts("Original", "Occupied"));
    }

    #[test]
    fn global_rename_allows_unshadowed_name() {
        let source = concat!(
            "global function Original\n",
            "void function Original() {}\n",
            "void function Use() { Original() }\n",
        );
        let mut workspace = WorkspaceIndex::default();
        index_file(&mut workspace, uri("safe"), source);

        assert!(!workspace.global_rename_conflicts("Original", "Available"));
    }
}
