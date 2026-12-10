//! Disposable source and dependency ownership shared by every harness runner.
//!
//! A snapshot contains no links to the caller's source or dependency files. Source
//! links outside the declared roots fail closed. Internal source and dependency
//! aliases retain their topology, but point only inside the snapshot; workspace
//! packages bind to the candidate rather than a dependency-owner checkout.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use crate::types::{ExecutionContext, Language, RuntimeProfile, SourceContext};

pub struct OwnedWorkspace {
    directory: Arc<tempfile::TempDir>,
    context: ExecutionContext,
    source_roots: Vec<PathBuf>,
    dependency_object_paths: Vec<PathBuf>,
}

impl OwnedWorkspace {
    pub fn new(context: &ExecutionContext, profile: RuntimeProfile) -> Result<Self, String> {
        Self::materialize(context, profile, true)
    }

    pub(super) fn inline(
        context: &ExecutionContext,
        profile: RuntimeProfile,
    ) -> Result<Self, String> {
        Self::materialize(context, profile, false)
    }

    fn materialize(
        context: &ExecutionContext,
        profile: RuntimeProfile,
        include_source: bool,
    ) -> Result<Self, String> {
        let directory = Arc::new(
            super::runtime_tempdir(profile)
                .map_err(|error| format!("failed to create owned workspace: {error}"))?,
        );
        let root = if include_source && context.workspace_root.join("__init__.py").is_file() {
            context
                .workspace_root
                .file_name()
                .filter(|name| super::is_valid_python_module_name(&name.to_string_lossy()))
                .map(|name| directory.path().join(name))
                .unwrap_or_else(|| directory.path().join("workspace"))
        } else {
            directory.path().join("workspace")
        };
        std::fs::create_dir(&root)
            .map_err(|error| format!("failed to create owned workspace root: {error}"))?;
        let root = std::fs::canonicalize(&root)
            .map_err(|error| format!("failed to canonicalize owned workspace root: {error}"))?;
        let mut dependency_object_paths = Vec::new();
        if include_source {
            dependency_object_paths = snapshot_source_tree(
                &context.workspace_root,
                &root,
                context.materialization_source_root.as_deref(),
            )?
            .dependency_object_paths;
            if context.target_source.language == Language::Python {
                preserve_python_ancestor_test_files(
                    &context.workspace_root,
                    &root,
                    context.materialization_source_root.as_deref(),
                    context
                        .test_source
                        .as_ref()
                        .and_then(|source| source.source_file.as_deref()),
                    context.target_source.source_file.as_deref(),
                )?;
            }
        }
        let original = std::fs::canonicalize(&context.workspace_root)
            .map_err(|error| format!("failed to resolve source workspace: {error}"))?;
        let mut source_roots = Vec::new();
        if include_source {
            source_roots.push(original.clone());
            if context.workspace_root != original {
                source_roots.push(context.workspace_root.clone());
            }
            if let Some(trusted) = context.materialization_source_root.as_ref() {
                let canonical = std::fs::canonicalize(trusted).map_err(|error| {
                    format!("failed to resolve trusted source identity: {error}")
                })?;
                if !source_roots.contains(&canonical) {
                    source_roots.push(canonical);
                }
                if trusted.is_absolute() && !source_roots.contains(trusted) {
                    source_roots.push(trusted.clone());
                }
            }
        }
        let map = |path: &Path| -> Result<PathBuf, String> {
            path.strip_prefix(&context.workspace_root)
                .or_else(|_| path.strip_prefix(&original))
                .map(|relative| root.join(relative))
                .map_err(|_| {
                    format!(
                        "execution path is outside the source workspace: {}",
                        path.display()
                    )
                })
        };
        let map_source = |source: &SourceContext| -> Result<SourceContext, String> {
            let mut mapped = source.clone();
            mapped.source_file = source.source_file.as_deref().map(map).transpose()?;
            Ok(mapped)
        };
        let mut mapped = context.clone();
        mapped.invocation_dir = map(&context.invocation_dir).unwrap_or_else(|_| root.clone());
        mapped.workspace_root = root.clone();
        mapped.materialization_source_root = None;
        mapped.target_package_root = map(&context.target_package_root)?;
        mapped.test_package_root = context.test_package_root.as_deref().map(map).transpose()?;
        mapped.target_source = map_source(&context.target_source)?;
        mapped.test_source = context.test_source.as_ref().map(map_source).transpose()?;
        mapped.dependency_roots.clear();
        for dependency in context.dependency_roots.iter().filter(|_| include_source) {
            let destination = if let Ok(destination) = map(dependency) {
                destination
            } else if context
                .materialization_source_root
                .as_ref()
                .is_some_and(|source| dependency.starts_with(source))
            {
                root.join(
                    dependency
                        .strip_prefix(context.materialization_source_root.as_ref().unwrap())
                        .unwrap(),
                )
            } else {
                // Ambient ancestors are not source roots. Snapshot their dependency
                // graph instead of retaining a writable resolver fallback to them.
                root.join(".court-jester/dependency-roots")
                    .join(mapped.dependency_roots.len().to_string())
            };
            if !destination.join("node_modules").exists()
                && dependency.join("node_modules").is_dir()
            {
                let source = std::fs::canonicalize(dependency.join("node_modules"))
                    .map_err(|error| format!("failed to resolve dependency root: {error}"))?;
                let mut snapshot = Snapshot::for_existing(&root)?;
                snapshot
                    .copy_dependency(&source, &destination.join("node_modules"))
                    .map_err(|error| format!("failed to snapshot dependencies: {error}"))?;
                dependency_object_paths.extend(snapshot.dependency_object_paths);
            }
            if !mapped.dependency_roots.contains(&destination) {
                mapped.dependency_roots.push(destination);
            }
        }
        if !mapped
            .dependency_roots
            .contains(&mapped.target_package_root)
        {
            mapped
                .dependency_roots
                .insert(0, mapped.target_package_root.clone());
        }
        if !mapped.dependency_roots.contains(&root) {
            mapped.dependency_roots.push(root.clone());
        }
        // Preserve Python src/ and lib/ package layouts inside the owned workspace so
        // PYTHONPATH resolves the owned/instrumented/mutated package ahead of any
        // ambient editable install (.egg-link / .pth) pointing to the caller's tree.
        if mapped.target_source.language == crate::types::Language::Python {
            let mut python_layout_roots: Vec<PathBuf> = Vec::new();
            if let Some(parent) = mapped
                .target_source
                .source_file
                .as_deref()
                .and_then(Path::parent)
            {
                if let Some((pkg_parent, _)) =
                    super::instrumentation::find_python_package_root(parent)
                {
                    if pkg_parent.starts_with(&root) && !python_layout_roots.contains(&pkg_parent) {
                        python_layout_roots.push(pkg_parent);
                    }
                }
            }
            let src_dir = root.join("src");
            if src_dir.is_dir() && !python_layout_roots.contains(&src_dir) {
                python_layout_roots.push(src_dir);
            }
            for layout_root in python_layout_roots.into_iter().rev() {
                if !mapped.dependency_roots.contains(&layout_root) {
                    mapped.dependency_roots.insert(0, layout_root);
                }
            }
        }
        Ok(Self {
            directory,
            context: mapped,
            source_roots,
            dependency_object_paths,
        })
    }

    pub fn context(&self) -> &ExecutionContext {
        &self.context
    }

    pub fn root(&self) -> &Path {
        &self.context.workspace_root
    }

    /// Write only after checking every destination component. In particular an
    /// absolute path, parent traversal, or an external destination link cannot
    /// turn a generated harness or a mutant into a write to the caller's tree.
    pub fn write(&self, relative: &Path, contents: &[u8]) -> Result<PathBuf, String> {
        let relative = super::normalize_harness_path(relative)?;
        let canonical =
            owned_source_path(self.context(), self.root(), &self.root().join(relative))?;
        let relative = canonical
            .strip_prefix(self.root())
            .map_err(|_| "owned mutation destination escapes workspace root".to_string())?;
        write_owned_file(self.root(), relative, contents)
    }

    /// Logical source roots retain their host identities; private dependency
    /// roles are runtime-relative so the same metadata works in Docker.
    pub(super) fn node_resolution_mapping(&self) -> Result<String, String> {
        #[derive(serde::Serialize)]
        struct Mapping<'a> {
            source_roots: &'a [PathBuf],
            dependency_object_paths: &'a [PathBuf],
        }
        serde_json::to_string(&Mapping {
            source_roots: &self.source_roots,
            dependency_object_paths: &self.dependency_object_paths,
        })
        .map_err(|error| format!("failed to encode owned source mapping: {error}"))
    }

    pub(super) fn lease(&self) -> Arc<tempfile::TempDir> {
        self.directory.clone()
    }
}

/// Resolve user-facing source identities before mapping them into the private
/// tree. Existing ancestors are canonicalized even when a generated leaf does
/// not exist yet, so aliases neither fail spuriously nor bypass root ownership.
pub(super) fn owned_source_path(
    context: &ExecutionContext,
    owned_root: &Path,
    path: &Path,
) -> Result<PathBuf, String> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        context.invocation_dir.join(path)
    };
    let resolved = canonical_source_identity(&absolute)?;
    for root in
        std::iter::once(&context.workspace_root).chain(context.materialization_source_root.iter())
    {
        let canonical_root = std::fs::canonicalize(root).map_err(|error| {
            format!(
                "cannot resolve declared source root '{}': {error}",
                root.display()
            )
        })?;
        if let Ok(relative) = resolved.strip_prefix(canonical_root) {
            let relative = super::normalize_harness_path(relative)?;
            let destination = canonical_source_identity(&owned_root.join(relative))?;
            if !destination.starts_with(owned_root) {
                return Err("owned execution source escapes workspace root".into());
            }
            return Ok(destination);
        }
    }
    Err(format!(
        "execution source is outside the owned workspace: {}",
        path.display()
    ))
}

fn canonical_source_identity(path: &Path) -> Result<PathBuf, String> {
    for ancestor in path.ancestors() {
        match std::fs::canonicalize(ancestor) {
            Ok(canonical) => {
                let suffix = path
                    .strip_prefix(ancestor)
                    .map_err(|error| format!("cannot resolve execution source: {error}"))?;
                return Ok(crate::normalize_lexical(&canonical.join(suffix)));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!(
                    "cannot resolve execution source '{}': {error}",
                    path.display()
                ))
            }
        }
    }
    Err(format!(
        "cannot resolve execution source: {}",
        path.display()
    ))
}

pub fn write_owned_file(root: &Path, relative: &Path, contents: &[u8]) -> Result<PathBuf, String> {
    let relative = super::normalize_harness_path(relative)?;
    let root = std::fs::canonicalize(root)
        .map_err(|error| format!("owned workspace is unavailable: {error}"))?;
    let mut parent = root.clone();
    if let Some(directory) = relative.parent() {
        for component in directory.components() {
            let Component::Normal(name) = component else {
                return Err("invalid owned destination".into());
            };
            parent.push(name);
            match std::fs::symlink_metadata(&parent) {
                Ok(_) => {
                    let canonical = std::fs::canonicalize(&parent)
                        .map_err(|error| format!("owned destination is unavailable: {error}"))?;
                    if !canonical.starts_with(&root) || !canonical.is_dir() {
                        return Err("owned destination escapes workspace root".into());
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir(&parent)
                        .map_err(|error| format!("failed to create owned directory: {error}"))?;
                }
                Err(error) => return Err(format!("failed to inspect owned destination: {error}")),
            }
        }
    }
    let destination = root.join(relative);
    match std::fs::symlink_metadata(&destination) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Err("owned file destination must not be a symlink or directory".into());
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("failed to inspect owned file: {error}")),
    }
    use std::io::Write;
    let mut file = tempfile::NamedTempFile::new_in(&parent)
        .map_err(|error| format!("failed to create owned file: {error}"))?;
    file.write_all(contents)
        .map_err(|error| format!("failed to write owned file: {error}"))?;
    file.persist(&destination)
        .map_err(|error| format!("failed to install owned file: {error}"))?;
    Ok(destination)
}

/// Explicitly retain ancestor `conftest.py`, parent package `__init__.py`, and
/// pytest/Python project config files along Python test/target paths within the
/// declared workspace root so owned snapshots never lose fixture or package context.
fn preserve_python_ancestor_test_files(
    workspace_root: &Path,
    owned_root: &Path,
    trusted_source: Option<&Path>,
    test_source: Option<&Path>,
    target_source: Option<&Path>,
) -> Result<(), String> {
    const PRESERVED_FILENAMES: &[&str] = &[
        "conftest.py",
        "__init__.py",
        "pytest.ini",
        "pyproject.toml",
        "setup.cfg",
        "tox.ini",
    ];
    let canonical_root = std::fs::canonicalize(workspace_root)
        .map_err(|error| format!("failed to resolve Python snapshot root: {error}"))?;
    let canonical_trusted = trusted_source
        .map(std::fs::canonicalize)
        .transpose()
        .map_err(|error| format!("failed to resolve trusted Python snapshot root: {error}"))?;
    let mut visited = std::collections::HashSet::new();
    for source in [test_source, target_source].into_iter().flatten() {
        let Some(start) = source.parent() else {
            continue;
        };
        let resolved_start = std::fs::canonicalize(start).unwrap_or_else(|_| start.to_path_buf());
        if !resolved_start.starts_with(&canonical_root) {
            continue;
        }
        for ancestor in resolved_start.ancestors() {
            if !ancestor.starts_with(&canonical_root) {
                break;
            }
            if !visited.insert(ancestor.to_path_buf()) {
                if ancestor == canonical_root {
                    break;
                }
                continue;
            }
            let Ok(relative_dir) = ancestor.strip_prefix(&canonical_root) else {
                break;
            };
            for filename in PRESERVED_FILENAMES {
                let candidate = ancestor.join(filename);
                if !candidate.is_file() {
                    continue;
                }
                let resolved_file = std::fs::canonicalize(&candidate).map_err(|error| {
                    format!(
                        "failed to resolve Python ancestor file '{}': {error}",
                        candidate.display()
                    )
                })?;
                if !super::materialization_path_is_allowed(
                    &resolved_file,
                    &canonical_root,
                    canonical_trusted.as_deref(),
                ) {
                    return Err(format!(
                        "Python ancestor file symlink escapes declared roots: {}",
                        candidate.display()
                    ));
                }
                let relative_file = if relative_dir.as_os_str().is_empty() {
                    PathBuf::from(filename)
                } else {
                    relative_dir.join(filename)
                };
                let destination = owned_root.join(&relative_file);
                if destination.exists() {
                    continue;
                }
                let bytes = std::fs::read(&resolved_file).map_err(|error| {
                    format!(
                        "failed to read Python ancestor file '{}': {error}",
                        candidate.display()
                    )
                })?;
                write_owned_file(owned_root, &relative_file, &bytes)?;
            }
            if ancestor == canonical_root {
                break;
            }
        }
    }
    Ok(())
}

/// Materialize source and dependency files without retaining external write
/// aliases. The destination must be an empty, disposable directory.
pub fn copy_owned_source_tree(
    source: &Path,
    destination: &Path,
    trusted_source: Option<&Path>,
) -> Result<(), String> {
    snapshot_source_tree(source, destination, trusted_source).map(|_| ())
}

fn snapshot_source_tree(
    source: &Path,
    destination: &Path,
    trusted_source: Option<&Path>,
) -> Result<Snapshot, String> {
    let source = std::fs::canonicalize(source)
        .map_err(|error| format!("failed to resolve snapshot source: {error}"))?;
    let trusted = trusted_source
        .map(std::fs::canonicalize)
        .transpose()
        .map_err(|error| format!("failed to resolve trusted snapshot source: {error}"))?;
    if std::fs::symlink_metadata(destination)
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err("owned snapshot destination must not be a symlink".into());
    }
    if destination.exists()
        && std::fs::read_dir(destination)
            .map_err(|error| error.to_string())?
            .next()
            .is_some()
    {
        return Err("owned snapshot destination must be empty".into());
    }
    let destination = std::fs::canonicalize(destination).map_err(|error| error.to_string())?;
    if trusted
        .as_ref()
        .is_some_and(|trusted| destination.starts_with(trusted))
    {
        return Err("owned snapshot must be outside its trusted source tree".into());
    }
    if destination.starts_with(&source) {
        return Err("owned snapshot must be outside its source tree".into());
    }
    let mut snapshot = Snapshot {
        root: destination.clone(),
        mapped: BTreeMap::new(),
        packages: BTreeMap::new(),
        dependency_trees: Vec::new(),
        source_aliases: Vec::new(),
        dependency_object_paths: Vec::new(),
        external_objects: 0,
    };
    snapshot
        .copy_source(
            &source,
            &destination,
            &source,
            trusted.as_deref(),
            &mut Vec::new(),
        )
        .map_err(|error| format!("failed to snapshot source: {error}"))?;
    // Alias links are installed before their targets may have been visited.
    // Copy an explicitly referenced ignored/trusted object only when ordinary
    // traversal did not already materialize its canonical owned location.
    let mut dependency_source_aliases = Vec::new();
    while !snapshot.source_aliases.is_empty() {
        for (canonical, owned) in std::mem::take(&mut snapshot.source_aliases) {
            if snapshot
                .dependency_trees
                .iter()
                .any(|(_, dependency)| owned.starts_with(dependency))
            {
                dependency_source_aliases.push(owned);
                continue;
            }
            if owned.exists() {
                continue;
            }
            if std::fs::symlink_metadata(&owned).is_ok() {
                return Err(format!(
                    "source alias has no canonical owned target: {}",
                    owned.display()
                ));
            }
            if canonical.is_dir() {
                snapshot
                    .copy_source(
                        &canonical,
                        &owned,
                        &source,
                        trusted.as_deref(),
                        &mut Vec::new(),
                    )
                    .map_err(|error| format!("failed to snapshot source alias target: {error}"))?;
            } else {
                if let Some(parent) = owned.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                std::fs::copy(&canonical, &owned).map_err(|error| error.to_string())?;
                snapshot.mapped.entry(canonical).or_insert(owned);
            }
        }
    }
    // Discover every package before linking dependencies, including packages
    // whose source path sorts after node_modules in directory enumeration.
    snapshot
        .discover_packages(&destination)
        .map_err(|error| error.to_string())?;
    let dependency_trees = std::mem::take(&mut snapshot.dependency_trees)
        .into_iter()
        .map(|(source, destination)| {
            std::fs::canonicalize(source).map(|source| (source, destination))
        })
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(|error| error.to_string())?;
    for (source, destination) in &dependency_trees {
        snapshot
            .mapped
            .entry(source.clone())
            .or_insert_with(|| destination.clone());
    }
    for (dependency, destination) in dependency_trees {
        snapshot
            .copy_dependency(&dependency, &destination)
            .map_err(|error| format!("failed to snapshot dependencies: {error}"))?;
    }
    for owned in dependency_source_aliases {
        if !owned.exists() {
            return Err(format!(
                "source alias has no canonical owned dependency target: {}",
                owned.display()
            ));
        }
    }
    Ok(snapshot)
}

struct Snapshot {
    root: PathBuf,
    mapped: BTreeMap<PathBuf, PathBuf>,
    packages: BTreeMap<String, Option<PathBuf>>,
    dependency_trees: Vec<(PathBuf, PathBuf)>,
    source_aliases: Vec<(PathBuf, PathBuf)>,
    dependency_object_paths: Vec<PathBuf>,
    external_objects: usize,
}

impl Snapshot {
    fn for_existing(root: &Path) -> Result<Self, String> {
        let mut snapshot = Self {
            root: root.to_path_buf(),
            mapped: BTreeMap::new(),
            packages: BTreeMap::new(),
            dependency_trees: Vec::new(),
            source_aliases: Vec::new(),
            dependency_object_paths: Vec::new(),
            external_objects: 0,
        };
        snapshot
            .discover_packages(root)
            .map_err(|error| error.to_string())?;
        Ok(snapshot)
    }

    fn discover_packages(&mut self, directory: &Path) -> std::io::Result<()> {
        if let Some(name) = package_name(directory) {
            self.packages
                .entry(name)
                .and_modify(|existing| {
                    if existing.as_deref() != Some(directory) {
                        *existing = None;
                    }
                })
                .or_insert_with(|| Some(directory.to_path_buf()));
        }
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            if !super::materialization_entry_is_ignored(&self.root, directory, &entry.file_name())
                && entry.file_type()?.is_dir()
            {
                self.discover_packages(&entry.path())?;
            }
        }
        Ok(())
    }

    fn copy_source(
        &mut self,
        source: &Path,
        destination: &Path,
        source_root: &Path,
        trusted: Option<&Path>,
        active: &mut Vec<PathBuf>,
    ) -> std::io::Result<()> {
        let canonical = std::fs::canonicalize(source)?;
        if !super::materialization_path_is_allowed(&canonical, source_root, trusted) {
            return Err(ownership_error(format!(
                "source symlink escapes declared roots: {}",
                source.display()
            )));
        }
        if active.contains(&canonical) {
            return Err(ownership_error(format!(
                "source symlink cycle: {}",
                source.display()
            )));
        }
        active.push(canonical.clone());
        self.mapped
            .entry(canonical.clone())
            .or_insert_with(|| destination.to_path_buf());
        std::fs::create_dir_all(destination)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "node_modules" {
                if entry.path().is_dir() {
                    self.dependency_trees
                        .push((entry.path(), destination.join(name)));
                }
                continue;
            }
            if super::materialization_entry_is_ignored(source_root, &canonical, &name) {
                continue;
            }
            let path = entry.path();
            let resolved = std::fs::canonicalize(&path)?;
            if !super::materialization_path_is_allowed(&resolved, source_root, trusted) {
                return Err(ownership_error(format!(
                    "source symlink escapes declared roots: {}",
                    path.display()
                )));
            }
            let target = destination.join(name);
            if entry.file_type()?.is_symlink() {
                let relative = resolved
                    .strip_prefix(source_root)
                    .or_else(|error| {
                        trusted.map_or(Err(error), |trusted| resolved.strip_prefix(trusted))
                    })
                    .map_err(|_| ownership_error("source alias has no declared owner"))?;
                let canonical_owned = self.root.join(relative);
                owned_symlink(&self.root, &canonical_owned, &target)?;
                self.source_aliases.push((resolved, canonical_owned));
                continue;
            }
            if resolved.is_dir() {
                self.copy_source(&path, &target, source_root, trusted, active)?;
            } else if resolved.is_file() {
                std::fs::copy(&resolved, &target)?;
                self.mapped.entry(resolved).or_insert(target);
            } else {
                return Err(ownership_error(format!(
                    "unsupported source filesystem entry: {}",
                    path.display()
                )));
            }
        }
        active.pop();
        Ok(())
    }

    fn workspace_target(&self, source: &Path) -> std::io::Result<Option<PathBuf>> {
        if source
            .components()
            .any(|component| component.as_os_str() == "node_modules")
        {
            return Ok(None);
        }
        for ancestor in source.ancestors() {
            if let Some(name) = package_name(ancestor) {
                if let Some(destination) = self.packages.get(&name) {
                    let destination = destination.as_ref().ok_or_else(|| {
                        ownership_error(format!("ambiguous workspace package ownership: {name}"))
                    })?;
                    let mapped = destination.join(source.strip_prefix(ancestor).unwrap());
                    if !mapped.exists() {
                        return Err(ownership_error(format!(
                            "workspace dependency is absent from candidate package: {}",
                            mapped.display()
                        )));
                    }
                    return Ok(Some(mapped));
                }
                break;
            }
        }
        Ok(None)
    }

    fn mapped_target(&self, source: &Path) -> Option<PathBuf> {
        source.ancestors().find_map(|ancestor| {
            self.mapped
                .get(ancestor)
                .map(|destination| destination.join(source.strip_prefix(ancestor).unwrap()))
        })
    }

    fn copy_dependency(&mut self, source: &Path, destination: &Path) -> std::io::Result<()> {
        let metadata = std::fs::symlink_metadata(source)?;
        let canonical = std::fs::canonicalize(source)?;
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if metadata.file_type().is_symlink() {
            if let Some(target) = self
                .workspace_target(&canonical)?
                .or_else(|| self.mapped_target(&canonical))
            {
                return owned_symlink(&self.root, &target, destination);
            }
            // An external package store or file is copied once, then all aliases
            // point to the private copy. Preserve the package's relative imports.
            let package = canonical
                .ancestors()
                .find(|ancestor| ancestor.join("package.json").is_file());
            let source_root = package.unwrap_or(&canonical);
            let target = loop {
                self.external_objects += 1;
                let candidate = self
                    .root
                    .join(".court-jester/dependency-objects")
                    .join(self.external_objects.to_string());
                if !candidate.exists() {
                    break candidate;
                }
            };
            self.dependency_object_paths.push(
                target
                    .strip_prefix(&self.root)
                    .map_err(|_| ownership_error("dependency object escapes owned root"))?
                    .to_path_buf(),
            );
            self.copy_dependency(source_root, &target)?;
            return owned_symlink(
                &self.root,
                &target.join(canonical.strip_prefix(source_root).unwrap()),
                destination,
            );
        }
        self.mapped
            .entry(canonical)
            .or_insert_with(|| destination.to_path_buf());
        if metadata.is_dir() {
            std::fs::create_dir_all(destination)?;
            for entry in std::fs::read_dir(source)? {
                let entry = entry?;
                if matches!(entry.file_name().to_str(), Some(".git" | ".hg" | ".svn")) {
                    continue;
                }
                self.copy_dependency(&entry.path(), &destination.join(entry.file_name()))?;
            }
        } else if metadata.is_file() {
            std::fs::copy(source, destination)?;
        } else {
            return Err(ownership_error(format!(
                "unsupported dependency filesystem entry: {}",
                source.display()
            )));
        }
        Ok(())
    }
}

fn package_name(directory: &Path) -> Option<String> {
    let package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(directory.join("package.json")).ok()?).ok()?;
    package
        .get("name")?
        .as_str()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn ownership_error(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::PermissionDenied, message.into())
}

fn owned_symlink(root: &Path, target: &Path, link: &Path) -> std::io::Result<()> {
    if !target.starts_with(root) || !link.starts_with(root) {
        return Err(ownership_error("dependency link escapes owned workspace"));
    }
    let parent = link
        .parent()
        .ok_or_else(|| ownership_error("dependency link has no parent"))?;
    let common = parent
        .components()
        .zip(target.components())
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for _ in parent.components().skip(common) {
        relative.push("..");
    }
    for component in target.components().skip(common) {
        relative.push(component);
    }
    if relative.as_os_str().is_empty() {
        relative.push(".");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(relative, link)
    }
    #[cfg(not(unix))]
    {
        let _ = relative;
        Err(ownership_error(
            "owned filesystem links are unsupported on this platform",
        ))
    }
}
