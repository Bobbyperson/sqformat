use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sqformat_lsp::{
    DeclarationKind, LoadOrder, OwnedDeclaration, OwnedDocumentSymbol, OwnedSignature, ScriptEntry,
    SemanticDocument, TypeIdentity, ValueSource, VmTargets, analyze_document, position_at,
    read_manifest, workspace_symbols,
};
use tower_lsp_server::ls_types::{
    Diagnostic, DiagnosticRelatedInformation, Location, NumberOrString, OneOf, Uri,
    WorkspaceFolder, WorkspaceSymbol,
};

const MAX_WORKSPACE_DIAGNOSTICS: usize = 500;
const MAX_LINT_DIAGNOSTICS: usize = 100;

#[derive(Clone, Debug)]
pub struct WorkspaceOccurrence {
    pub uri: Uri,
    pub range: tower_lsp_server::ls_types::Range,
    pub declaration: bool,
}

#[derive(Clone, Debug)]
pub struct WorkspaceDeclaration {
    pub uri: Uri,
    pub range: tower_lsp_server::ls_types::Range,
    pub name: String,
    pub kind: DeclarationKind,
    pub detail: String,
    pub targets: VmTargets,
}

#[derive(Clone, Debug)]
pub struct WorkspaceMember {
    pub uri: Uri,
    pub range: tower_lsp_server::ls_types::Range,
    pub name: String,
    pub kind: DeclarationKind,
    pub detail: String,
    pub targets: VmTargets,
}

pub type ResolvedType = sqfmt_lint::ResolvedType<Uri>;

#[derive(Clone, Debug)]
pub struct IndexedFile {
    source: String,
    symbols: Vec<OwnedDocumentSymbol>,
    semantic: SemanticDocument,
    lint: sqfmt_lint::Analysis,
    analysis_diagnostics: Vec<Diagnostic>,
}

impl IndexedFile {
    pub fn new(
        source: String,
        symbols: Vec<OwnedDocumentSymbol>,
        semantic: SemanticDocument,
        lint: sqfmt_lint::Analysis,
    ) -> Self {
        Self {
            source,
            symbols,
            semantic,
            lint,
            analysis_diagnostics: Vec::new(),
        }
    }

    pub fn read(uri: &Uri) -> std::io::Result<Self> {
        let path = uri.to_file_path().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file URI")
        })?;
        if !std::fs::symlink_metadata(&path)?.file_type().is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        let source = std::fs::read_to_string(path)?;
        // Indexed files retain enough analysis for workspace diagnostics and lookups.
        let analysis = analyze_document(&source);
        let diagnostics = if analysis.analysis_limited {
            analysis.syntax_diagnostics(&source)
        } else {
            Vec::new()
        };
        let mut file = Self::new(source, analysis.symbols, analysis.semantic, analysis.lint);
        file.analysis_diagnostics = diagnostics;
        Ok(file)
    }
}

#[derive(Clone, Debug, Default)]
pub struct WorkspaceIndex {
    revision: u64,
    scan_revision: u64,
    file_revisions: HashMap<Uri, u64>,
    folders: Vec<WorkspaceFolder>,
    api_source_roots: Vec<PathBuf>,
    api_files: HashSet<Uri>,
    api_manifests: HashSet<Uri>,
    /// Shared so a snapshot of the index for a background pass does not copy every file.
    files: HashMap<Uri, Arc<IndexedFile>>,
    /// Scripts a `mod.json` describes, by the file they name.
    scripts: HashMap<Uri, ScriptEntry>,
    manifests: HashMap<Uri, String>,
}

/// The workspace-wide lint tables, built once per diagnostic pass and shared by every document
/// that pass checks.
pub struct DiagnosticTables<'a> {
    lint: sqfmt_lint::Workspace,
    semantic: sqfmt_lint::SemanticWorkspace<'a, Uri>,
}

/// Lint settings by config file, each file read once per diagnostic pass. A config that cannot
/// be read, or that names rules that do not exist, leaves a message for the server to log.
#[derive(Debug, Default)]
pub struct LintConfigs {
    configs: HashMap<Option<PathBuf>, sqfmt_lib::config::LintConfig>,
    pub messages: Vec<String>,
}

impl WorkspaceIndex {
    pub fn scan_revision(&self) -> u64 {
        self.scan_revision
    }

    /// Never replace disk/folder mutations committed since this scan started. The caller
    /// restores current open buffers. Pending reads keep their tickets across the commit.
    pub fn commit_scan(&mut self, revision: u64, mut scanned: Self) -> bool {
        if self.scan_revision != revision {
            return false;
        }
        scanned.revision = self.revision + 1;
        scanned.scan_revision = revision + 1;
        scanned.file_revisions = self.file_revisions.clone();
        *self = scanned;
        true
    }

    pub fn begin_file_change(&mut self, uri: &Uri) -> u64 {
        self.revision += 1;
        self.file_revisions.insert(uri.clone(), self.revision);
        self.revision
    }

    pub fn apply_file_change(
        &mut self,
        uri: Uri,
        revision: u64,
        file: Option<IndexedFile>,
    ) -> bool {
        if self.file_revisions.get(&uri) != Some(&revision) {
            return false;
        }
        match file {
            Some(file) => self.insert(uri, file),
            None => self.remove(&uri),
        }
        true
    }

    pub fn diagnostic_tables(&self) -> DiagnosticTables<'_> {
        DiagnosticTables {
            lint: sqfmt_lint::Workspace::new(self.files.values().map(|file| &file.lint)),
            semantic: self.semantic_workspace(),
        }
    }

    fn semantic_workspace(&self) -> sqfmt_lint::SemanticWorkspace<'_, Uri> {
        sqfmt_lint::SemanticWorkspace::new(self.files.iter().map(|(uri, file)| {
            sqfmt_lint::SemanticFile {
                id: uri.clone(),
                document: &file.semantic,
                targets: self.file_targets(uri),
            }
        }))
    }

    /// Runs the semantic rule set once for an open document and attaches duplicate locations.
    pub fn semantic_diagnostics(
        &self,
        tables: &DiagnosticTables<'_>,
        uri: &Uri,
        source: &str,
        semantic: &SemanticDocument,
        options: &sqfmt_lint::LintOptions,
    ) -> Vec<Diagnostic> {
        let mut raw = tables.semantic.diagnostics_with_document(uri, semantic);
        raw.retain(|diagnostic| options.enables(diagnostic.rule));
        if let Some(file) = self.files.get(uri) {
            file.lint.retain_unsuppressed(&mut raw);
        }
        let mut diagnostics = lint_diagnostics(source, raw);
        for diagnostic in &mut diagnostics {
            if diagnostic.code
                != Some(NumberOrString::String(
                    sqfmt_lint::DUPLICATE_DECLARATION_RULE.to_string(),
                ))
            {
                continue;
            }
            if let Some(duplicate) = semantic
                .duplicates
                .iter()
                .find(|duplicate| lsp_range(source, duplicate.range.clone()) == diagnostic.range)
            {
                diagnostic.related_information = Some(vec![DiagnosticRelatedInformation {
                    location: Location::new(
                        uri.clone(),
                        lsp_range(source, duplicate.previous.clone()),
                    ),
                    message: format!("`{}` is first declared here", duplicate.name),
                }]);
            }
        }
        diagnostics
    }

    pub fn lint_diagnostics(
        &self,
        tables: &DiagnosticTables<'_>,
        uri: &Uri,
        options: sqfmt_lint::LintOptions,
    ) -> Vec<Diagnostic> {
        let Some(file) = self.files.get(uri) else {
            return Vec::new();
        };
        lint_diagnostics_for(file, &tables.lint, options)
    }

    pub fn lint_options(
        &self,
        uri: &Uri,
        advisory_lints: bool,
        config_file: Option<&Path>,
        configs: &mut LintConfigs,
    ) -> sqfmt_lint::LintOptions {
        configured_lint_options(uri, advisory_lints, config_file, configs)
    }

    fn indexed_semantic_diagnostics(
        &self,
        uri: &Uri,
        file: &IndexedFile,
        workspace: &sqfmt_lint::SemanticWorkspace<'_, Uri>,
        options: &sqfmt_lint::LintOptions,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = workspace.diagnostics(uri);
        diagnostics.retain(|diagnostic| options.enables(diagnostic.rule));
        file.lint.retain_unsuppressed(&mut diagnostics);
        let mut diagnostics = lint_diagnostics(&file.source, diagnostics);
        for diagnostic in &mut diagnostics {
            if diagnostic.code
                != Some(NumberOrString::String(
                    sqfmt_lint::DUPLICATE_DECLARATION_RULE.to_string(),
                ))
            {
                continue;
            }
            if let Some(duplicate) = file.semantic.duplicates.iter().find(|duplicate| {
                lsp_range(&file.source, duplicate.range.clone()) == diagnostic.range
            }) {
                diagnostic.related_information = Some(vec![DiagnosticRelatedInformation {
                    location: Location::new(
                        uri.clone(),
                        lsp_range(&file.source, duplicate.previous.clone()),
                    ),
                    message: format!("`{}` is first declared here", duplicate.name),
                }]);
            }
        }
        diagnostics
    }

    pub fn set_folders(&mut self, folders: Vec<WorkspaceFolder>) {
        self.scan_revision += 1;
        self.folders = folders;
    }

    pub fn set_api_source_roots(&mut self, mut roots: Vec<PathBuf>) {
        self.scan_revision += 1;
        roots.retain(|root| root.is_absolute());
        roots.sort();
        roots.dedup();
        self.api_source_roots = roots;
    }

    pub fn add_folders(&mut self, folders: Vec<WorkspaceFolder>) {
        self.scan_revision += 1;
        for folder in folders {
            if !self
                .folders
                .iter()
                .any(|existing| existing.uri == folder.uri)
            {
                self.folders.push(folder);
            }
        }
    }

    pub fn remove_folders(&mut self, folders: &[WorkspaceFolder]) {
        self.scan_revision += 1;
        let removed: Vec<_> = folders
            .iter()
            .filter_map(|folder| folder.uri.to_file_path())
            .collect();
        self.folders
            .retain(|folder| !folders.iter().any(|removed| removed.uri == folder.uri));
        self.files.retain(|uri, _| {
            uri.to_file_path()
                .is_none_or(|path| !removed.iter().any(|root| path.starts_with(root.as_ref())))
        });
        self.scripts.retain(|uri, _| {
            uri.to_file_path()
                .is_none_or(|path| !removed.iter().any(|root| path.starts_with(root.as_ref())))
        });
        self.manifests.retain(|uri, _| {
            uri.to_file_path()
                .is_none_or(|path| !removed.iter().any(|root| path.starts_with(root.as_ref())))
        });
        self.api_manifests
            .retain(|uri| self.manifests.contains_key(uri));
        self.file_revisions.retain(|uri, _| {
            uri.to_file_path()
                .is_none_or(|path| !removed.iter().any(|root| path.starts_with(root.as_ref())))
        });
    }

    pub fn insert(&mut self, uri: Uri, file: IndexedFile) {
        self.scan_revision += 1;
        self.insert_open_document(uri, file);
    }

    /// Open buffers are restored after every scan, so typing must not continually restart
    /// a slow workspace scan. File tickets still advance to invalidate older disk reads.
    pub fn insert_open_document(&mut self, uri: Uri, file: IndexedFile) {
        self.begin_file_change(&uri);
        if self.is_api_uri(&uri) {
            self.api_files.insert(uri.clone());
        } else {
            self.api_files.remove(&uri);
        }
        self.files.insert(uri, Arc::new(file));
    }

    pub fn remove(&mut self, uri: &Uri) {
        self.scan_revision += 1;
        self.begin_file_change(uri);
        self.api_files.remove(uri);
        self.files.remove(uri);
    }

    pub fn is_api_file(&self, uri: &Uri) -> bool {
        self.api_files.contains(uri)
    }

    /// Lint findings for every indexed file, including files no editor currently has open.
    pub fn lint_diagnostic_publications(
        &self,
        advisory_lints: bool,
        config_file: Option<&Path>,
        open_files: &HashSet<Uri>,
        configs: &mut LintConfigs,
    ) -> Vec<(Uri, Vec<Diagnostic>)> {
        let DiagnosticTables {
            lint: workspace,
            semantic: semantic_workspace,
        } = self.diagnostic_tables();
        let mut publications = self
            .files
            .iter()
            .filter(|(uri, _)| !self.api_files.contains(*uri))
            .filter(|(uri, _)| !open_files.contains(*uri))
            .filter_map(|(uri, file)| {
                let options = configured_lint_options(uri, advisory_lints, config_file, configs);
                let mut diagnostics = file.analysis_diagnostics.clone();
                diagnostics.extend(lint_diagnostics_for(file, &workspace, options.clone()));
                diagnostics.truncate(MAX_LINT_DIAGNOSTICS);
                diagnostics.extend(
                    self.indexed_semantic_diagnostics(uri, file, &semantic_workspace, &options)
                        .into_iter()
                        .take(MAX_WORKSPACE_DIAGNOSTICS),
                );
                (!diagnostics.is_empty()).then(|| (uri.clone(), diagnostics))
            })
            .collect::<Vec<_>>();
        publications.extend(
            self.manifests
                .iter()
                .filter(|(uri, _)| !self.api_manifests.contains(*uri))
                .filter_map(|(uri, source)| {
                    let options =
                        configured_lint_options(uri, advisory_lints, config_file, configs);
                    let diagnostics = workspace
                        .manifest_diagnostics(source)
                        .into_iter()
                        .filter(|diagnostic| options.enables(diagnostic.rule))
                        .collect();
                    let mut diagnostics = lint_diagnostics(source, diagnostics);
                    diagnostics.truncate(MAX_LINT_DIAGNOSTICS);
                    (!diagnostics.is_empty()).then(|| (uri.clone(), diagnostics))
                }),
        );
        publications.sort_by(|left, right| left.0.cmp(&right.0));
        publications
    }

    /// The VMs a file can run in according to the manifest that lists it. Files no manifest
    /// mentions keep every VM open.
    pub fn file_targets(&self, uri: &Uri) -> VmTargets {
        self.scripts
            .get(uri)
            .map_or(VmTargets::ALL, |script| script.targets)
    }

    /// Where a file sits in the project's load sequence, if a manifest lists it.
    pub fn load_order(&self, uri: &Uri) -> Option<LoadOrder> {
        self.scripts.get(uri).map(|script| script.load_order)
    }

    /// The targets of a declaration, narrowed by the VMs its file runs in.
    fn declaration_targets(&self, uri: &Uri, declaration: &OwnedDeclaration) -> VmTargets {
        declaration.targets.intersection(self.file_targets(uri))
    }

    pub fn scan(&mut self) -> usize {
        let workspace_roots: Vec<_> = self
            .folders
            .iter()
            .filter_map(|folder| folder.uri.to_file_path().map(|path| path.into_owned()))
            .collect();
        let mut roots = workspace_roots.clone();
        roots.extend(self.api_source_roots.iter().cloned());
        self.files.retain(|uri, _| {
            uri.to_file_path()
                .is_none_or(|path| !roots.iter().any(|root| path.starts_with(root)))
        });
        self.api_files.clear();
        self.api_manifests.clear();
        self.scripts.clear();
        self.manifests.clear();
        let mut workspace_manifests = Vec::new();
        for root in workspace_roots {
            self.scan_directory(&root, &mut workspace_manifests);
        }
        let mut api_manifests = Vec::new();
        for root in self.api_source_roots.clone() {
            self.scan_directory(&root, &mut api_manifests);
        }
        self.load_manifests(workspace_manifests, false);
        self.load_manifests(api_manifests, true);
        self.files.len()
    }

    /// Rereads every manifest, for when one changed on disk.
    pub fn rescan_manifests(&mut self) {
        self.scan_revision += 1;
        let mut workspace_manifests = Vec::new();
        for root in self
            .folders
            .iter()
            .filter_map(|folder| folder.uri.to_file_path().map(|path| path.into_owned()))
            .collect::<Vec<_>>()
        {
            collect_manifests(&root, &mut workspace_manifests);
        }
        let mut api_manifests = Vec::new();
        for root in &self.api_source_roots {
            collect_manifests(root, &mut api_manifests);
        }
        self.scripts.clear();
        self.manifests.clear();
        self.api_manifests.clear();
        self.load_manifests(workspace_manifests, false);
        self.load_manifests(api_manifests, true);
    }

    fn load_manifests(&mut self, manifests: Vec<PathBuf>, api: bool) {
        for manifest in manifests {
            if let Some(uri) = Uri::from_file_path(&manifest)
                && let Ok(source) = std::fs::read_to_string(&manifest)
            {
                if api && self.is_api_uri(&uri) {
                    self.api_manifests.insert(uri.clone());
                }
                self.manifests.insert(uri, source);
            }
            for (path, entry) in read_manifest(&manifest) {
                if let Some(uri) = Uri::from_file_path(&path) {
                    self.scripts.insert(uri, entry);
                }
            }
        }
    }

    pub fn query(&self, query: &str, limit: usize) -> Vec<WorkspaceSymbol> {
        let mut matches = self
            .files
            .iter()
            .flat_map(|(uri, file)| {
                workspace_symbols(&file.symbols, query)
                    .into_iter()
                    .map(move |symbol| {
                        let range = tower_lsp_server::ls_types::Range::new(
                            position_at(&file.source, symbol.selection_range.start),
                            position_at(&file.source, symbol.selection_range.end),
                        );
                        (
                            symbol.score,
                            WorkspaceSymbol {
                                name: symbol.name,
                                kind: symbol.kind,
                                tags: None,
                                container_name: symbol.container_name,
                                location: OneOf::Left(Location::new(uri.clone(), range)),
                                data: None,
                            },
                        )
                    })
            })
            .collect::<Vec<_>>();
        matches.sort_by(|(left_score, left), (right_score, right)| {
            left_score
                .cmp(right_score)
                .then_with(|| {
                    left.name
                        .to_ascii_lowercase()
                        .cmp(&right.name.to_ascii_lowercase())
                })
                .then_with(|| left.location_uri().cmp(right.location_uri()))
        });
        matches
            .into_iter()
            .take(limit)
            .map(|(_, symbol)| symbol)
            .collect()
    }

    /// Definitions of an exported name, keeping only those a caller in `targets` could reach.
    pub fn definitions(&self, name: &str, targets: VmTargets) -> Vec<Location> {
        let mut locations = self
            .files
            .iter()
            .flat_map(|(uri, file)| {
                file.semantic
                    .declarations
                    .iter()
                    .filter(move |declaration| {
                        declaration.is_global
                            && declaration.name == name
                            && self
                                .declaration_targets(uri, declaration)
                                .compatible_with(targets)
                    })
                    .map(move |declaration| {
                        Location::new(
                            uri.clone(),
                            tower_lsp_server::ls_types::Range::new(
                                position_at(&file.source, declaration.range.start),
                                position_at(&file.source, declaration.range.end),
                            ),
                        )
                    })
            })
            .collect::<Vec<_>>();
        // Definitions are presented in the order the project loads them, so a duplicated global
        // reads in the sequence the game would see it.
        locations.sort_by(|left, right| {
            self.load_order(&left.uri)
                .cmp(&self.load_order(&right.uri))
                .then_with(|| left.uri.cmp(&right.uri))
                .then_with(|| left.range.start.cmp(&right.range.start))
        });
        locations
    }

    pub fn global_occurrences(&self, name: &str) -> Vec<WorkspaceOccurrence> {
        let mut occurrences = self
            .files
            .iter()
            .flat_map(|(uri, file)| {
                let declarations = file
                    .semantic
                    .declarations
                    .iter()
                    .filter(move |declaration| declaration.is_global && declaration.name == name)
                    .map(move |declaration| WorkspaceOccurrence {
                        uri: uri.clone(),
                        range: lsp_range(&file.source, declaration.range.clone()),
                        declaration: true,
                    });
                let references =
                    file.semantic
                        .global_references(name)
                        .into_iter()
                        .map(move |range| WorkspaceOccurrence {
                            uri: uri.clone(),
                            range: lsp_range(&file.source, range),
                            declaration: false,
                        });
                declarations.chain(references)
            })
            .collect::<Vec<_>>();
        occurrences.sort_by(|left, right| {
            left.uri
                .cmp(&right.uri)
                .then_with(|| left.range.start.cmp(&right.range.start))
                .then_with(|| right.declaration.cmp(&left.declaration))
        });
        occurrences
    }

    pub fn global_rename_conflicts(&self, old_name: &str, new_name: &str) -> bool {
        if self.files.values().any(|file| {
            file.semantic
                .declarations_named(new_name)
                .any(|declaration| declaration.is_global)
        }) {
            return true;
        }

        self.files.values().any(|file| {
            let old_declaration_in_file = file
                .semantic
                .declarations_named(old_name)
                .any(|declaration| declaration.is_global);
            if old_declaration_in_file
                && file
                    .semantic
                    .declarations_named(new_name)
                    .any(|declaration| {
                        declaration.file_scope
                            && !declaration.namespaced
                            && declaration.owner.is_none()
                    })
            {
                return true;
            }

            file.semantic
                .global_references(old_name)
                .into_iter()
                .any(|reference| {
                    file.semantic
                        .visible_declarations(reference.start)
                        .into_iter()
                        .any(|declaration| declaration.name == new_name)
                })
        })
    }

    pub fn global_declarations(&self, name: &str) -> Vec<WorkspaceDeclaration> {
        let mut declarations = self
            .files
            .iter()
            .flat_map(|(uri, file)| {
                file.semantic
                    .declarations
                    .iter()
                    .filter(move |declaration| declaration.is_global && declaration.name == name)
                    .map(move |declaration| WorkspaceDeclaration {
                        uri: uri.clone(),
                        range: lsp_range(&file.source, declaration.range.clone()),
                        name: declaration.name.clone(),
                        kind: declaration.kind,
                        detail: declaration.detail.clone(),
                        targets: self.declaration_targets(uri, declaration),
                    })
            })
            .collect::<Vec<_>>();
        declarations.sort_by(|left, right| {
            left.uri
                .cmp(&right.uri)
                .then_with(|| left.range.start.cmp(&right.range.start))
        });
        declarations
    }

    /// The kind an exported name is declared with, when every declaration agrees.
    pub fn global_declaration_kinds(&self) -> HashMap<String, Option<DeclarationKind>> {
        let mut kinds = HashMap::new();
        for declaration in self
            .files
            .values()
            .flat_map(|file| &file.semantic.declarations)
        {
            if declaration.is_global {
                kinds
                    .entry(declaration.name.clone())
                    .and_modify(|kind| {
                        if *kind != Some(declaration.kind) {
                            *kind = None;
                        }
                    })
                    .or_insert(Some(declaration.kind));
            }
        }
        kinds
    }

    pub fn globals(&self) -> Vec<WorkspaceDeclaration> {
        let mut declarations = self
            .files
            .iter()
            .flat_map(|(uri, file)| {
                file.semantic
                    .declarations
                    .iter()
                    .filter(|declaration| declaration.is_global)
                    .map(move |declaration| WorkspaceDeclaration {
                        uri: uri.clone(),
                        range: lsp_range(&file.source, declaration.range.clone()),
                        name: declaration.name.clone(),
                        kind: declaration.kind,
                        detail: declaration.detail.clone(),
                        targets: self.declaration_targets(uri, declaration),
                    })
            })
            .collect::<Vec<_>>();
        declarations.sort_by(|left, right| {
            left.name
                .cmp(&right.name)
                .then_with(|| left.uri.cmp(&right.uri))
                .then_with(|| left.range.start.cmp(&right.range.start))
        });
        declarations
    }

    pub fn resolve_value_owner(&self, uri: &Uri, value: &ValueSource) -> Option<ResolvedType> {
        self.semantic_workspace().resolve_value_owner(uri, value)
    }

    pub fn resolve_value_owner_with_document(
        &self,
        uri: &Uri,
        semantic: &SemanticDocument,
        value: &ValueSource,
    ) -> Option<ResolvedType> {
        self.semantic_workspace()
            .resolve_value_owner_with_document(uri, semantic, value)
    }

    pub fn resolve_type_identity(
        &self,
        uri: &Uri,
        identity: &TypeIdentity,
    ) -> Option<ResolvedType> {
        self.semantic_workspace()
            .resolve_type_identity(uri, identity)
    }

    pub fn callable_signatures_with_document(
        &self,
        uri: &Uri,
        semantic: &SemanticDocument,
        callable: &ValueSource,
    ) -> Vec<OwnedSignature> {
        self.semantic_workspace()
            .callable_signatures_with_document(uri, semantic, callable)
    }

    pub fn members_for_type_at_with_document(
        &self,
        owner: &ResolvedType,
        override_uri: Option<&Uri>,
        override_semantic: Option<&SemanticDocument>,
        offset: usize,
    ) -> Vec<WorkspaceMember> {
        self.semantic_workspace()
            .members_for_type_at_with_document(owner, override_uri, override_semantic, offset)
            .into_iter()
            .filter_map(|member| self.workspace_member(member))
            .collect()
    }

    fn workspace_member(&self, member: sqfmt_lint::SemanticMember<Uri>) -> Option<WorkspaceMember> {
        let source = &self.files.get(&member.file)?.source;
        Some(WorkspaceMember {
            uri: member.file,
            range: lsp_range(source, member.range),
            name: member.name,
            kind: member.kind,
            detail: member.detail,
            targets: member.targets,
        })
    }

    pub fn member_declarations_for_type(
        &self,
        owner: &ResolvedType,
        name: &str,
    ) -> Vec<WorkspaceMember> {
        self.semantic_workspace()
            .member_declarations_for_type(owner, name)
            .into_iter()
            .filter_map(|member| self.workspace_member(member))
            .collect()
    }

    pub fn member_owner_for_type(&self, owner: &ResolvedType, name: &str) -> Option<ResolvedType> {
        self.semantic_workspace().member_owner_for_type(owner, name)
    }

    pub fn member_occurrences_for_type(
        &self,
        owner: &ResolvedType,
        name: &str,
    ) -> Vec<WorkspaceOccurrence> {
        let mut occurrences = self
            .files
            .iter()
            .flat_map(|(uri, file)| {
                let declarations = file
                    .semantic
                    .declarations
                    .iter()
                    .filter(move |declaration| {
                        declaration_owner_matches(uri, declaration, owner)
                            && declaration.name == name
                    })
                    .map(move |declaration| WorkspaceOccurrence {
                        uri: uri.clone(),
                        range: lsp_range(&file.source, declaration.range.clone()),
                        declaration: true,
                    });
                let references = file
                    .semantic
                    .member_references
                    .iter()
                    .filter(move |reference| {
                        if !reference.available || reference.name != name {
                            return false;
                        }
                        self.resolve_value_owner(uri, &reference.receiver)
                            .and_then(|receiver| self.member_owner_for_type(&receiver, name))
                            .as_ref()
                            == Some(owner)
                    })
                    .map(move |reference| WorkspaceOccurrence {
                        uri: uri.clone(),
                        range: lsp_range(&file.source, reference.range.clone()),
                        declaration: false,
                    });
                let bare_references = file
                    .semantic
                    .references
                    .iter()
                    .filter(move |reference| {
                        reference.name == name
                            && reference.target.as_ref().is_some_and(|target| {
                                file.semantic.declaration_for_range(target).is_some_and(
                                    |declaration| {
                                        declaration_owner_matches(uri, declaration, owner)
                                    },
                                )
                            })
                    })
                    .map(move |reference| WorkspaceOccurrence {
                        uri: uri.clone(),
                        range: lsp_range(&file.source, reference.range.clone()),
                        declaration: false,
                    });
                declarations.chain(references).chain(bare_references)
            })
            .collect::<Vec<_>>();
        occurrences.sort_by(|left, right| {
            left.uri
                .cmp(&right.uri)
                .then_with(|| left.range.start.cmp(&right.range.start))
                .then_with(|| right.declaration.cmp(&left.declaration))
        });
        occurrences
    }

    fn scan_directory(&mut self, directory: &Path, manifests: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                self.scan_directory(&path, manifests);
            } else if !file_type.is_file() {
                continue;
            } else if path.file_name().is_some_and(|name| name == "mod.json") {
                manifests.push(path);
            } else if is_squirrel_file(&path)
                && let Some(uri) = Uri::from_file_path(&path)
                && let Ok(indexed) = IndexedFile::read(&uri)
            {
                self.insert(uri, indexed);
            }
        }
    }

    fn is_api_uri(&self, uri: &Uri) -> bool {
        let Some(path) = uri.to_file_path() else {
            return false;
        };
        self.api_source_roots
            .iter()
            .any(|root| path.starts_with(root))
            && !self.folders.iter().any(|folder| {
                folder
                    .uri
                    .to_file_path()
                    .is_some_and(|root| path.starts_with(root.as_ref()))
            })
    }
}

fn collect_manifests(directory: &Path, manifests: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            collect_manifests(&path, manifests);
        } else if file_type.is_file() && path.file_name().is_some_and(|name| name == "mod.json") {
            manifests.push(path);
        }
    }
}

trait WorkspaceSymbolExt {
    fn location_uri(&self) -> &Uri;
}

impl WorkspaceSymbolExt for WorkspaceSymbol {
    fn location_uri(&self) -> &Uri {
        match &self.location {
            OneOf::Left(location) => &location.uri,
            OneOf::Right(location) => &location.uri,
        }
    }
}

fn is_squirrel_file(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| matches!(extension, "nut" | "gnut"))
}

fn declaration_owner_matches(
    uri: &Uri,
    declaration: &OwnedDeclaration,
    owner: &ResolvedType,
) -> bool {
    match (declaration.owner.as_ref(), owner) {
        (Some(TypeIdentity::Nominal(declaration_owner)), ResolvedType::Nominal(owner)) => {
            declaration_owner == owner
        }
        (
            Some(TypeIdentity::Structural(declaration_owner)),
            ResolvedType::Structural {
                file: owner_uri,
                range,
            },
        ) => uri == owner_uri && declaration_owner == range,
        _ => false,
    }
}

fn lint_diagnostics_for(
    file: &IndexedFile,
    workspace: &sqfmt_lint::Workspace,
    options: sqfmt_lint::LintOptions,
) -> Vec<Diagnostic> {
    lint_diagnostics(
        &file.source,
        workspace.diagnostics_with_options(&file.lint, options),
    )
}

fn configured_lint_options(
    uri: &Uri,
    advisory_lints: bool,
    config_file: Option<&Path>,
    configs: &mut LintConfigs,
) -> sqfmt_lint::LintOptions {
    let path = config_file.map(Path::to_path_buf).or_else(|| {
        uri.to_file_path()
            .and_then(|path| path.parent().map(Path::to_path_buf))
            .and_then(|directory| sqfmt_lib::config::find(&directory))
    });
    let options = |configured: sqfmt_lib::config::LintConfig| sqfmt_lint::LintOptions {
        advisory: advisory_lints,
        select: configured.select.map(|rules| rules.into_iter().collect()),
        extend_select: configured.extend_select.into_iter().collect(),
        extend_ignore: configured.extend_ignore.into_iter().collect(),
        known_signals: configured.known_signals.into_iter().collect(),
    };
    if let Some(configured) = configs.configs.get(&path) {
        return options(configured.clone());
    }
    let configured = match &path {
        Some(config_path) => match sqfmt_lib::config::FileConfig::read(config_path) {
            Ok(config) => config.lint,
            Err(error) => {
                configs
                    .messages
                    .push(format!("{error}; linting with the default rules"));
                sqfmt_lib::config::LintConfig::default()
            }
        },
        None => sqfmt_lib::config::LintConfig::default(),
    };
    configs.configs.insert(path.clone(), configured.clone());
    let options = options(configured);
    if let Some(config_path) = &path {
        for selector in options.unknown_selectors() {
            configs.messages.push(format!(
                "{}: unknown lint rule `{selector}`",
                config_path.display()
            ));
        }
    }
    options
}

fn lint_diagnostics(source: &str, diagnostics: Vec<sqfmt_lint::Diagnostic>) -> Vec<Diagnostic> {
    diagnostics
        .into_iter()
        .map(|lint| {
            let mut diagnostic = sqformat_lsp::warning(source, lint.range, lint.message);
            diagnostic.code = Some(NumberOrString::String(lint.rule.to_string()));
            diagnostic
        })
        .collect()
}

fn lsp_range(source: &str, range: std::ops::Range<usize>) -> tower_lsp_server::ls_types::Range {
    tower_lsp_server::ls_types::Range::new(
        position_at(source, range.start),
        position_at(source, range.end),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Directory(PathBuf);

    impl Directory {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let path = std::env::temp_dir().join("review-lsp").join(format!(
                "workspace-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn folder(&self) -> WorkspaceFolder {
            WorkspaceFolder {
                uri: Uri::from_file_path(&self.0).unwrap(),
                name: "test".into(),
            }
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn stale_scans_cannot_restore_deleted_files_or_undo_folder_changes() {
        let root = Directory::new();
        let added = Directory::new();
        let file = root.0.join("ghost.nut");
        std::fs::write(&file, "void function Ghost() {}\n").unwrap();
        let uri = Uri::from_file_path(&file).unwrap();
        let mut workspace = WorkspaceIndex::default();
        workspace.set_folders(vec![root.folder()]);
        workspace.scan();
        let snapshot = workspace.clone();
        let revision = workspace.scan_revision();
        std::fs::remove_file(&file).unwrap();
        workspace.remove(&uri);
        workspace.add_folders(vec![added.folder()]);
        assert!(!workspace.commit_scan(revision, snapshot));
        assert!(workspace.query("Ghost", 100).is_empty());
        assert!(
            workspace
                .folders
                .iter()
                .any(|folder| folder.uri == added.folder().uri)
        );
        let mut fresh = workspace.clone();
        let revision = workspace.scan_revision();
        fresh.scan();
        assert!(workspace.commit_scan(revision, fresh));
        assert!(workspace.query("Ghost", 100).is_empty());
    }

    #[test]
    fn failed_reads_remove_stale_symbols_and_outdated_reads_cannot_replace_newer_changes() {
        let root = Directory::new();
        let path = root.0.join("changed.nut");
        let uri = Uri::from_file_path(&path).unwrap();
        std::fs::write(&path, "void function Ghost() {}\n").unwrap();
        let mut workspace = WorkspaceIndex::default();
        workspace.insert(uri.clone(), IndexedFile::read(&uri).unwrap());
        let older = workspace.begin_file_change(&uri);
        let old_file = IndexedFile::read(&uri).unwrap();
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        let latest = workspace.begin_file_change(&uri);
        let read = IndexedFile::read(&uri);
        assert!(read.is_err());
        assert!(workspace.apply_file_change(uri.clone(), latest, read.ok()));
        assert!(!workspace.apply_file_change(uri, older, Some(old_file)));
        assert!(workspace.query("Ghost", 100).is_empty());
    }

    #[test]
    fn scans_preserve_pending_read_tickets() {
        let root = Directory::new();
        let path = root.0.join("pending.nut");
        let uri = Uri::from_file_path(&path).unwrap();
        std::fs::write(&path, "void function New() {}\n").unwrap();
        let mut workspace = WorkspaceIndex::default();
        workspace.set_folders(vec![root.folder()]);
        let ticket = workspace.begin_file_change(&uri);
        let revision = workspace.scan_revision();
        let mut scanned = workspace.clone();
        scanned.scan();
        assert!(workspace.commit_scan(revision, scanned));
        assert!(workspace.apply_file_change(uri.clone(), ticket, IndexedFile::read(&uri).ok()));
        assert_eq!(workspace.query("New", 100).len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn nonregular_files_and_symlinks_are_never_read_or_indexed() {
        let root = Directory::new();
        let socket_path = root.0.join("socket.nut");
        let _socket = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
        let file = root.0.join("real.nut");
        std::fs::write(&file, "void function Real() {}\n").unwrap();
        let symlink = root.0.join("link.nut");
        std::os::unix::fs::symlink(&file, &symlink).unwrap();
        assert!(IndexedFile::read(&Uri::from_file_path(&socket_path).unwrap()).is_err());
        assert!(IndexedFile::read(&Uri::from_file_path(&symlink).unwrap()).is_err());
        let mut workspace = WorkspaceIndex::default();
        workspace.set_folders(vec![root.folder()]);
        assert_eq!(workspace.scan(), 1);
        assert_eq!(workspace.query("Real", 100).len(), 1);
    }

    #[test]
    fn indexing_deep_source_publishes_a_limit_diagnostic() {
        let root = Directory::new();
        let path = root.0.join("deep.nut");
        std::fs::write(
            &path,
            format!("local x={}1{}", "(".repeat(4000), ")".repeat(4000)),
        )
        .unwrap();
        let file = IndexedFile::read(&Uri::from_file_path(&path).unwrap()).unwrap();
        assert!(file.semantic.declarations.is_empty());
        assert!(
            file.analysis_diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("nesting limit"))
        );
    }
}
