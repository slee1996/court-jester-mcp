//! Node.js ESM package resolver loader, tsconfig path-alias handling, and
//! project dependency path helpers.

use super::runtime_tempdir;

pub(super) struct NodePackageResolver {
    pub(super) _directory: tempfile::TempDir,
    pub(super) loader: std::path::PathBuf,
}

pub(super) fn create_node_package_resolver(
    runtime_profile: crate::types::RuntimeProfile,
) -> Result<NodePackageResolver, String> {
    create_node_package_resolver_with_virtual_type_imports(runtime_profile, None)
}

pub(super) fn create_node_package_resolver_with_virtual_type_imports(
    runtime_profile: crate::types::RuntimeProfile,
    virtual_type_imports: Option<&str>,
) -> Result<NodePackageResolver, String> {
    let directory = runtime_tempdir(runtime_profile)
        .map_err(|error| format!("failed to create Node package resolver: {error}"))?;
    let loader = directory.path().join("package-resolver.mjs");
    let loader_source = r##"
import { readFileSync, realpathSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createRequire } from "node:module";

const ownership = process.env.COURT_JESTER_NODE_OWNERSHIP_HELPER
  ? createRequire(import.meta.url)(process.env.COURT_JESTER_NODE_OWNERSHIP_HELPER)
  : undefined;

const mode = process.env.COURT_JESTER_NODE_RESOLUTION_MODE || "";
const overlayRoot = realPathOrSelf(process.env.COURT_JESTER_NODE_OVERLAY_ROOT || "");
const sourceRoot = realPathOrSelf(process.env.COURT_JESTER_NODE_SOURCE_ROOT || "");
const targetRoot = realPathOrSelf(process.env.COURT_JESTER_NODE_TARGET_ROOT || "");
const overlayTargetRoot = realPathOrSelf(
  process.env.COURT_JESTER_NODE_OVERLAY_TARGET_ROOT || "",
);
const generatedArtifact = realPathOrSelf(
  process.env.COURT_JESTER_NODE_GENERATED_ARTIFACT || "",
);
const loaderConfiguration = __COURT_JESTER_VIRTUAL_TYPE_IMPORTS__;
const virtualTypeImports = loaderConfiguration.removals || {};
const importRedirects = loaderConfiguration.redirects || {};
const targetSelfReferenceName = readSelfReferenceName(overlayTargetRoot);

function realPathOrSelf(value) {
  if (!value) return value;
  try {
    return realpathSync(value);
  } catch {
    return value;
  }
}

function readSelfReferenceName(root) {
  try {
    const manifest = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));
    return Object.hasOwn(manifest, "exports") ? manifest.name : undefined;
  } catch {
    return undefined;
  }
}

function isPackageSpecifier(specifier) {
  return !specifier.startsWith(".")
    && !specifier.startsWith("/")
    && !specifier.startsWith("#")
    && !/^[A-Za-z][A-Za-z0-9+.-]*:/.test(specifier);
}

function requestedPackageName(specifier) {
  const segments = specifier.split("/");
  return specifier.startsWith("@") ? segments.slice(0, 2).join("/") : segments[0];
}

function containsPath(root, candidate) {
  if (!root) return false;
  const relative = path.relative(root, candidate);
  return relative === "" || (!relative.startsWith(`..${path.sep}`)
    && relative !== ".."
    && !path.isAbsolute(relative));
}
const unsupportedAliasPrefix =
  "court-jester unsupported TypeScript path alias configuration:";
let cachedPathConfiguration;

function parseJsonConfig(configPath) {
  const source = readFileSync(configPath, "utf8");
  let withoutComments = "";
  let quote = "";
  let escaped = false;
  for (let index = 0; index < source.length; index += 1) {
    const character = source[index];
    const next = source[index + 1];
    if (quote) {
      withoutComments += character;
      if (escaped) escaped = false;
      else if (character === "\\") escaped = true;
      else if (character === quote) quote = "";
      continue;
    }
    if (character === '"' || character === "'") {
      quote = character;
      withoutComments += character;
      continue;
    }
    if (character === "/" && next === "/") {
      while (index < source.length && source[index] !== "\n") index += 1;
      withoutComments += "\n";
      continue;
    }
    if (character === "/" && next === "*") {
      index += 2;
      while (index < source.length && !(source[index] === "*" && source[index + 1] === "/")) {
        if (source[index] === "\n") withoutComments += "\n";
        index += 1;
      }
      index += 1;
      continue;
    }
    if (index !== 0 || character !== "\uFEFF") withoutComments += character;
  }

  let output = "";
  quote = "";
  escaped = false;
  for (let index = 0; index < withoutComments.length; index += 1) {
    const character = withoutComments[index];
    if (quote) {
      output += character;
      if (escaped) escaped = false;
      else if (character === "\\") escaped = true;
      else if (character === quote) quote = "";
      continue;
    }
    if (character === '"' || character === "'") {
      quote = character;
      output += character;
      continue;
    }
    if (character === ",") {
      let next = index + 1;
      while (next < withoutComments.length && /\s/.test(withoutComments[next])) next += 1;
      if (withoutComments[next] === "}" || withoutComments[next] === "]") continue;
    }
    output += character;
  }
  return JSON.parse(output);
}

function unsupportedAlias(message) {
  throw new Error(`${unsupportedAliasPrefix} ${message}`);
}

function resolveConfigExtends(configPath, value) {
  if (typeof value !== "string" || !value.startsWith(".")) {
    unsupportedAlias(`only project-relative tsconfig extends are supported (${configPath})`);
  }
  let candidate = path.resolve(path.dirname(configPath), value);
  if (!path.extname(candidate)) candidate += ".json";
  const resolved = realPathOrSelf(candidate);
  if (!containsPath(overlayRoot, resolved)) {
    unsupportedAlias(`tsconfig extends escapes the project mirror (${value})`);
  }
  return resolved;
}

function readPathConfiguration(configPath, visited = new Set()) {
  const resolvedConfig = realPathOrSelf(configPath);
  if (!containsPath(overlayRoot, resolvedConfig)) {
    unsupportedAlias(`tsconfig escapes the project mirror (${configPath})`);
  }
  if (visited.has(resolvedConfig)) {
    unsupportedAlias(`cyclic tsconfig extends (${configPath})`);
  }
  visited.add(resolvedConfig);
  let config;
  try {
    config = parseJsonConfig(resolvedConfig);
  } catch (error) {
    unsupportedAlias(`cannot parse ${configPath}: ${error.message}`);
  }
  let aliases = new Map();
  let baseUrl;
  if (config.extends !== undefined) {
    const inherited = readPathConfiguration(
      resolveConfigExtends(resolvedConfig, config.extends),
      visited,
    );
    aliases = new Map(inherited.aliases);
    baseUrl = inherited.baseUrl;
  }
  const compilerOptions = config.compilerOptions || {};
  if (compilerOptions.paths !== undefined
      && (typeof compilerOptions.paths !== "object" || Array.isArray(compilerOptions.paths))) {
    unsupportedAlias(`compilerOptions.paths must be an object (${configPath})`);
  }
  if (compilerOptions.baseUrl !== undefined) {
    if (typeof compilerOptions.baseUrl !== "string") {
      unsupportedAlias(`compilerOptions.baseUrl must be a string (${configPath})`);
    }
    baseUrl = path.resolve(path.dirname(resolvedConfig), compilerOptions.baseUrl);
    if (!containsPath(overlayRoot, baseUrl)) {
      unsupportedAlias(`baseUrl escapes the project mirror (${configPath})`);
    }
  }
  const mappingBase = baseUrl || path.dirname(resolvedConfig);
  for (const [pattern, targets] of Object.entries(compilerOptions.paths || {})) {
    if ((pattern.match(/\*/g) || []).length > 1
        || !Array.isArray(targets)
        || targets.length === 0
        || targets.some((target) => typeof target !== "string"
          || (target.match(/\*/g) || []).length > 1)) {
      unsupportedAlias(`unsupported path mapping '${pattern}' (${configPath})`);
    }
    for (const target of targets) {
      const staticPrefix = path.resolve(mappingBase, target.split("*", 1)[0]);
      if (!containsPath(overlayRoot, staticPrefix)) {
        unsupportedAlias(`path mapping '${pattern}' escapes the project mirror`);
      }
    }
    aliases.set(pattern, { base: mappingBase, targets });
  }
  visited.delete(resolvedConfig);
  return { aliases, baseUrl };
}

function configuredPathResolution() {
  if (cachedPathConfiguration !== undefined) return cachedPathConfiguration;
  let directory = overlayTargetRoot;
  while (directory && containsPath(overlayRoot, directory)) {
    for (const name of ["tsconfig.json", "jsconfig.json"]) {
      const candidate = path.join(directory, name);
      let isFile = false;
      try {
        isFile = statSync(candidate).isFile();
      } catch {}
      if (isFile) {
        cachedPathConfiguration = readPathConfiguration(candidate);
        return cachedPathConfiguration;
      }
    }
    if (directory === overlayRoot) break;
    directory = path.dirname(directory);
  }
  cachedPathConfiguration = { aliases: new Map(), baseUrl: undefined };
  return cachedPathConfiguration;
}

function matchPathAlias(pattern, specifier) {
  const star = pattern.indexOf("*");
  if (star < 0) return pattern === specifier ? "" : undefined;
  const prefix = pattern.slice(0, star);
  const suffix = pattern.slice(star + 1);
  if (!specifier.startsWith(prefix) || !specifier.endsWith(suffix)) return undefined;
  return specifier.slice(prefix.length, specifier.length - suffix.length);
}

function resolveAliasFile(candidate, root = overlayRoot) {
  const candidates = [
    candidate,
    ...[".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs", ".json"].map(
      (extension) => `${candidate}${extension}`,
    ),
    ...["index.ts", "index.tsx", "index.js", "index.jsx", "index.mjs", "index.cjs"].map(
      (name) => path.join(candidate, name),
    ),
  ];
  for (const possible of candidates) {
    if (!containsPath(root, possible)) {
      unsupportedAlias("resolved project path escapes the configured root");
    }
    try {
      const resolved = realpathSync(possible);
      if (!containsPath(root, resolved)) {
        unsupportedAlias("resolved project path escapes the configured root");
      }
      if (statSync(resolved).isFile()) return resolved;
    } catch {}
  }
  return undefined;
}

function resolvePathAlias(specifier) {
  const configuration = configuredPathResolution();
  let selected;
  for (const [pattern, entry] of configuration.aliases) {
    const wildcard = matchPathAlias(pattern, specifier);
    if (wildcard === undefined) continue;
    const star = pattern.indexOf("*");
    if (star < 0) {
      selected = { entry, wildcard };
      break;
    }
    if (!selected || star > selected.prefixLength) {
      selected = { entry, wildcard, prefixLength: star };
    }
  }
  if (selected) {
    for (const target of selected.entry.targets) {
      const relative = target.includes("*")
        ? target.replace("*", selected.wildcard)
        : target;
      const resolved = resolveAliasFile(path.resolve(selected.entry.base, relative));
      if (resolved) return resolved;
    }
  }
  return configuration.baseUrl
    ? resolveAliasFile(path.resolve(configuration.baseUrl, specifier))
    : undefined;
}
function isExplicitPathAliasSpecifier(specifier) {
  return specifier.startsWith("~/")
    || specifier.startsWith("~~/")
    || specifier.startsWith("@/")
    || specifier.startsWith("@@/")
    || specifier.startsWith("#");
}

function fileResolution(file) {
  const resolution = { url: pathToFileURL(file).href, shortCircuit: true };
  if (path.extname(file) === ".json") {
    resolution.format = "json";
    resolution.importAttributes = { type: "json" };
  }
  return resolution;
}
function aliasResolution(specifier) {
  const alias = resolvePathAlias(specifier);
  return alias ? fileResolution(alias) : undefined;
}

function relativeResolution(specifier, parentPath) {
  const root = containsPath(overlayRoot, parentPath)
    ? overlayRoot
    : containsPath(sourceRoot, parentPath)
      ? sourceRoot
      : undefined;
  if (!root) return undefined;
  let relative = resolveAliasFile(
    path.resolve(path.dirname(parentPath), specifier),
    root,
  );
  if (!relative && root === overlayRoot && sourceRoot) {
    const sourceParent = path.join(sourceRoot, path.relative(overlayRoot, parentPath));
    relative = resolveAliasFile(
      path.resolve(path.dirname(sourceParent), specifier),
      sourceRoot,
    );
  }
  return relative ? fileResolution(relative) : undefined;
}

function packageSubpathResolution(specifier, parentPath) {
  const packageName = requestedPackageName(specifier);
  if (specifier === packageName) return undefined;
  const root = containsPath(sourceRoot, parentPath)
    ? sourceRoot
    : containsPath(overlayRoot, parentPath)
      ? overlayRoot
      : undefined;
  if (!root) return undefined;
  let directory = path.dirname(parentPath);
  while (containsPath(root, directory)) {
    const resolved = resolveAliasFile(
      path.join(directory, "node_modules", specifier),
      root,
    );
    if (resolved) return fileResolution(resolved);
    if (directory === root) break;
    directory = path.dirname(directory);
  }
  return undefined;
}

function isInsideNodeModules(candidate) {
  return candidate.split(path.sep).includes("node_modules");
}

function overlayParentPath(context) {
  if (!overlayRoot || !context.parentURL?.startsWith("file:")) return undefined;
  try {
    const parentPath = realPathOrSelf(fileURLToPath(context.parentURL));
    return containsPath(overlayRoot, parentPath) ? parentPath : undefined;
  } catch {
    return undefined;
  }
}

function sourceProjectParentPath(context) {
  if (!sourceRoot || !context.parentURL?.startsWith("file:")) return undefined;
  try {
    const parentPath = realPathOrSelf(fileURLToPath(context.parentURL));
    return containsPath(sourceRoot, parentPath) ? parentPath : undefined;
  } catch {
    return undefined;
  }
}

function sourceParentURL(parentPath) {
  const relative = path.relative(overlayRoot, parentPath);
  return pathToFileURL(path.join(sourceRoot, relative)).href;
}

function projectRelativePath(parentPath) {
  if (!parentPath) return undefined;
  const root = containsPath(overlayRoot, parentPath)
    ? overlayRoot
    : containsPath(sourceRoot, parentPath)
      ? sourceRoot
      : undefined;
  return root ? path.relative(root, parentPath).split(path.sep).join("/") : undefined;
}


function packageWasNotFound(error, packageName) {
  if (error?.code !== "ERR_MODULE_NOT_FOUND") return false;
  return error.message?.includes(`Cannot find package '${packageName}'`) === true
    || error.message?.includes(`Cannot find package "${packageName}"`) === true;
}

export async function resolve(specifier, context, nextResolve) {
  const ownedSpecifier = ownership?.mapSource(specifier);
  if (ownedSpecifier) return nextResolve(ownedSpecifier, context);
  const parentPath = overlayParentPath(context);
  const projectParentPath = parentPath || sourceProjectParentPath(context);
  const importer = projectRelativePath(projectParentPath);
  const redirect = importer && importRedirects[importer]?.[specifier];
  if (redirect) {
    const redirected = relativeResolution(redirect, projectParentPath);
    if (redirected) return redirected;
  }
  if (projectParentPath && specifier.startsWith(".")) {
    const relative = relativeResolution(specifier, projectParentPath);
    if (relative) return relative;
  }
  if (projectParentPath && isExplicitPathAliasSpecifier(specifier)) {
    const alias = aliasResolution(specifier);
    if (alias) return alias;
  }
  if (!isPackageSpecifier(specifier)) {
    return nextResolve(specifier, context);
  }
  if (!parentPath || (ownership?.dependencyImporter(parentPath) ?? isInsideNodeModules(parentPath))) {
    try {
      return await nextResolve(specifier, context);
    } catch (error) {
      const packageSubpath = projectParentPath
        && error?.code === "ERR_MODULE_NOT_FOUND"
        ? packageSubpathResolution(specifier, projectParentPath)
        : undefined;
      if (packageSubpath) return packageSubpath;
      throw error;
    }
  }

  const packageName = requestedPackageName(specifier);
  if (mode === "existing") {
    try {
      return await nextResolve(specifier, context);
    } catch (error) {
      if (isInsideNodeModules(parentPath) || !packageWasNotFound(error, packageName)) {
        throw error;
      }
      const alias = aliasResolution(specifier);
      if (alias) return alias;
      if (parentPath === generatedArtifact) {
        const mappedParentURL = sourceParentURL(parentPath);
        if (mappedParentURL !== context.parentURL) {
          try {
            return await nextResolve(specifier, {
              ...context,
              parentURL: mappedParentURL,
            });
          } catch (mappedError) {
            if (!packageWasNotFound(mappedError, packageName)) throw mappedError;
          }
        }
        return nextResolve(specifier, {
          ...context,
          parentURL: pathToFileURL(path.join(targetRoot, "package.json")).href,
        });
      }
      return nextResolve(specifier, {
        ...context,
        parentURL: sourceParentURL(parentPath),
      });
    }
  }

  const originatesFromTarget = parentPath === generatedArtifact
    || containsPath(overlayTargetRoot, parentPath);
  if (!originatesFromTarget) {
    return nextResolve(specifier, {
      ...context,
      parentURL: sourceParentURL(parentPath),
    });
  }
  const resolutionRoot = packageName === targetSelfReferenceName
    ? overlayTargetRoot
    : targetRoot;
  try {
    return await nextResolve(specifier, {
      ...context,
      parentURL: pathToFileURL(path.join(resolutionRoot, "package.json")).href,
    });
  } catch (error) {
    if (!packageWasNotFound(error, packageName)) throw error;
    const alias = aliasResolution(specifier);
    if (alias) return alias;
    throw error;
  }
}

function projectJsonModule(url, context) {
  if (!url.startsWith("file:")
      || context.importAttributes?.type === "json"
      || (!overlayRoot && !sourceRoot)) {
    return undefined;
  }
  let filename;
  try {
    filename = realPathOrSelf(fileURLToPath(url));
  } catch {
    return undefined;
  }
  if (path.extname(filename) !== ".json"
      || !(containsPath(overlayRoot, filename) || containsPath(sourceRoot, filename))) {
    return undefined;
  }
  const value = JSON.parse(readFileSync(filename, "utf8"));
  return {
    format: "module",
    source: `export default ${JSON.stringify(value)};\n`,
    shortCircuit: true,
  };
}

const dependencyReadRetryDelays = [10, 25, 50, 100];

function isProjectDependencyURL(url) {
  if (!url.startsWith("file:") || !sourceRoot) return false;
  try {
    const filename = realPathOrSelf(fileURLToPath(url));
    return containsPath(sourceRoot, filename)
      && filename.split(path.sep).includes("node_modules");
  } catch {
    return false;
  }
}

function escapeRegExp(value) {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function rewriteTypeOnlyImports(url, loaded) {
  if (!url.startsWith("file:") || loaded?.source == null) return loaded;
  let importer;
  try {
    importer = projectRelativePath(realPathOrSelf(fileURLToPath(url)));
  } catch {
    return loaded;
  }
  const removals = importer && virtualTypeImports[importer];
  if (!removals) return loaded;
  let source = typeof loaded.source === "string"
    ? loaded.source
    : Buffer.from(loaded.source).toString("utf8");
  for (const [specifier, names] of Object.entries(removals)) {
    const pattern = new RegExp(
      `import\\s*\\{([^}]*)\\}\\s*from\\s*(["'])${escapeRegExp(specifier)}\\2\\s*;?`,
      "g",
    );
    source = source.replace(pattern, (statement, bindings) => {
      const removed = new Set(names);
      const kept = bindings.split(",").filter((binding) => {
        const sourceName = binding
          .trim()
          .replace(/^type\\s+/, "")
          .split(/\\s+as\\s+/)[0];
        return sourceName && !removed.has(sourceName);
      });
      if (kept.length === 0) {
        return statement.replace(/[^\n]/g, " ");
      }
      return statement.replace(bindings, ` ${kept.map((entry) => entry.trim()).join(", ")} `);
    });
  }
  return { ...loaded, source };
}

export async function load(url, context, nextLoad) {
  for (let attempt = 0; ; attempt += 1) {
    try {
      const jsonModule = projectJsonModule(url, context);
      const loaded = jsonModule || await nextLoad(url, context);
      return rewriteTypeOnlyImports(url, loaded);
    } catch (error) {
      if (error?.code !== "EACCES"
          || !isProjectDependencyURL(url)
          || attempt === dependencyReadRetryDelays.length) {
        throw error;
      }
      await new Promise((resolveRetry) => {
        setTimeout(resolveRetry, dependencyReadRetryDelays[attempt]);
      });
    }
  }
}
"##
    .replace(
        "__COURT_JESTER_VIRTUAL_TYPE_IMPORTS__",
        virtual_type_imports.unwrap_or(r#"{"removals":{},"redirects":{}}"#),
    );
    std::fs::write(&loader, loader_source)
        .map_err(|error| format!("failed to write Node package resolver: {error}"))?;
    Ok(NodePackageResolver {
        _directory: directory,
        loader,
    })
}

pub(super) fn node_dependency_paths(dependency_roots: &[std::path::PathBuf]) -> Vec<String> {
    dependency_roots
        .iter()
        .map(|root| root.join("node_modules"))
        .filter(|path| path.is_dir())
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

pub(super) fn node_package_resolver_roots(
    target_package_root: &std::path::Path,
    dependency_roots: &[std::path::PathBuf],
) -> Vec<String> {
    let mut roots = Vec::with_capacity(dependency_roots.len() + 1);
    for root in std::iter::once(target_package_root)
        .chain(dependency_roots.iter().map(std::path::PathBuf::as_path))
    {
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
        .into_iter()
        .map(|root| root.to_string_lossy().into_owned())
        .collect()
}

/// Resolve a project-installed `tsx` ESM loader entrypoint suitable for `node --import`.
///
/// Used when `node:test` runs `.tsx` / `.jsx` files where Node's built-in
/// `--experimental-transform-types` does not transform JSX syntax.
pub(super) fn tsx_project_import_path(
    target_package_root: &std::path::Path,
    dependency_roots: &[std::path::PathBuf],
) -> Option<std::path::PathBuf> {
    const CANDIDATES: &[&str] = &[
        "tsx/dist/loader.mjs",
        "tsx/dist/esm/index.mjs",
        "tsx/dist/preflight.cjs",
    ];
    for root in std::iter::once(target_package_root)
        .chain(dependency_roots.iter().map(std::path::PathBuf::as_path))
    {
        for relative in CANDIDATES {
            let candidate = root.join("node_modules").join(relative);
            if candidate.is_file() {
                return Some(std::fs::canonicalize(&candidate).unwrap_or(candidate));
            }
        }
    }
    None
}
