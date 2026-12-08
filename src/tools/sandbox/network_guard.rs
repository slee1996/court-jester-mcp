//! Runtime network/process guards, instrumentation preloads, and Vitest/TypeScript
//! coordinator scripts shared by local and isolated sandbox execution.

use crate::types::Language;

use super::runtime_tempdir;

fn vitest_package_entrypoint(
    package_dir: &std::path::Path,
    expected_entrypoint: Option<&std::path::Path>,
) -> Result<(std::path::PathBuf, bool), String> {
    let package_dir = std::fs::canonicalize(package_dir)
        .map_err(|error| format!("failed to resolve the Vitest package: {error}"))?;
    let manifest = std::fs::read_to_string(package_dir.join("package.json"))
        .map_err(|error| format!("failed to read the Vitest package manifest: {error}"))?;
    let package: serde_json::Value = serde_json::from_str(&manifest)
        .map_err(|error| format!("failed to parse the Vitest package manifest: {error}"))?;
    if package.get("name").and_then(serde_json::Value::as_str) != Some("vitest") {
        return Err("Vitest package manifest has an unexpected package name".into());
    }
    let bin = package
        .get("bin")
        .and_then(|value| {
            value
                .as_str()
                .or_else(|| value.get("vitest").and_then(serde_json::Value::as_str))
        })
        .ok_or_else(|| {
            "Vitest package manifest does not declare its JavaScript entrypoint".to_string()
        })?;
    let entrypoint = std::fs::canonicalize(package_dir.join(bin))
        .map_err(|error| format!("failed to resolve the Vitest JavaScript entrypoint: {error}"))?;
    if !entrypoint.starts_with(&package_dir) {
        return Err("Vitest JavaScript entrypoint escapes its package directory".into());
    }
    if expected_entrypoint.is_some_and(|expected| entrypoint != expected) {
        return Err("Vitest launcher target does not match its package manifest entrypoint".into());
    }
    let legacy_threads = package
        .get("version")
        .and_then(serde_json::Value::as_str)
        .and_then(|version| version.split('.').next())
        .and_then(|major| major.parse::<u64>().ok())
        == Some(0);
    Ok((entrypoint, legacy_threads))
}

pub(super) fn vitest_project_entrypoint(
    executable: &std::path::Path,
) -> Result<(std::path::PathBuf, bool), String> {
    let canonical_executable = std::fs::canonicalize(executable)
        .map_err(|error| format!("failed to resolve the Vitest executable: {error}"))?;
    let canonical_package = canonical_executable.ancestors().skip(1).find(|directory| {
        let parent = directory.parent();
        directory.file_name() != Some(std::ffi::OsStr::new(".bin"))
            && (parent.and_then(std::path::Path::file_name)
                == Some(std::ffi::OsStr::new("node_modules"))
                || (parent
                    .and_then(std::path::Path::file_name)
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|name| name.starts_with('@'))
                    && parent
                        .and_then(std::path::Path::parent)
                        .and_then(std::path::Path::file_name)
                        == Some(std::ffi::OsStr::new("node_modules"))))
    });
    if let Some(package_dir) = canonical_package {
        return vitest_package_entrypoint(package_dir, Some(&canonical_executable));
    }

    let metadata = std::fs::symlink_metadata(executable)
        .map_err(|error| format!("failed to inspect the Vitest executable: {error}"))?;
    if metadata.file_type().is_symlink() {
        return Err("Vitest launcher symlink does not resolve into a Vitest package".into());
    }

    let bin_dir = executable
        .parent()
        .filter(|directory| directory.file_name() == Some(std::ffi::OsStr::new(".bin")))
        .ok_or_else(|| "Vitest executable is not inside node_modules/.bin".to_string())?;
    let node_modules = bin_dir
        .parent()
        .filter(|directory| directory.file_name() == Some(std::ffi::OsStr::new("node_modules")))
        .ok_or_else(|| "Vitest executable is not inside node_modules/.bin".to_string())?;
    vitest_package_entrypoint(&node_modules.join("vitest"), None)
}

pub(super) struct NetworkGuard {
    pub(super) _directory: tempfile::TempDir,
    pub(super) python_sitecustomize: std::path::PathBuf,
    pub(super) node_preload: std::path::PathBuf,
    pub(super) instrumentation_preload: std::path::PathBuf,
    pub(super) instrumented_source: Option<std::path::PathBuf>,
    pub(super) vitest_coordinator: std::path::PathBuf,
    pub(super) portable_vitest_coordinator: std::path::PathBuf,
    pub(super) typescript_loader: std::path::PathBuf,
}

pub(super) fn create_network_guard(
    runtime_profile: crate::types::RuntimeProfile,
    instrumented_source: Option<&str>,
) -> Result<NetworkGuard, String> {
    let directory = runtime_tempdir(runtime_profile)
        .map_err(|error| format!("failed to create network guard: {error}"))?;
    let python_sitecustomize = directory.path().join("sitecustomize.py");
    let node_preload = directory.path().join("network-guard.cjs");
    let instrumentation_preload = directory.path().join("instrumentation-preload.cjs");
    let instrumented_source_path = instrumented_source
        .map(|source| {
            let path = directory.path().join("instrumented-target.ts");
            std::fs::write(&path, source)
                .map(|_| path)
                .map_err(|error| format!("failed to write instrumentation source: {error}"))
        })
        .transpose()?;
    let vitest_coordinator = directory.path().join("vitest-coordinator.mjs");
    let portable_vitest_coordinator = directory.path().join("portable-vitest-coordinator.mjs");
    let typescript_loader = directory.path().join("typescript-loader.mjs");
    std::fs::write(
        &python_sitecustomize,
        r#"
import asyncio
import os
import socket
import subprocess

_NETWORK_MESSAGE = "court-jester network access denied"
_PROCESS_MESSAGE = "court-jester process spawn denied"

def _deny_network(*_args, **_kwargs):
    raise PermissionError(_NETWORK_MESSAGE)

def _deny_process(*_args, **_kwargs):
    raise PermissionError(_PROCESS_MESSAGE)

for _name in (
    "connect", "connect_ex", "send", "sendall", "sendto", "sendmsg",
    "setpeername", "getpeername",
):
    if hasattr(socket.socket, _name):
        setattr(socket.socket, _name, _deny_network)
for _name in (
    "create_connection", "create_server", "getaddrinfo", "gethostbyname",
    "gethostbyname_ex", "gethostbyaddr", "getnameinfo",
):
    if hasattr(socket, _name):
        setattr(socket, _name, _deny_network)
for _name in ("create_connection", "create_datagram_endpoint", "create_server"):
    if hasattr(asyncio.BaseEventLoop, _name):
        setattr(asyncio.BaseEventLoop, _name, _deny_network)
for _name in ("sock_connect", "sock_sendall", "sock_sendto", "sock_recv", "sock_recv_into"):
    if hasattr(asyncio.BaseEventLoop, _name):
        setattr(asyncio.BaseEventLoop, _name, _deny_network)
for _name in (
    "open_connection", "start_server", "create_connection",
    "create_datagram_endpoint", "getaddrinfo",
):
    if hasattr(asyncio, _name):
        setattr(asyncio, _name, _deny_network)
for _name in (
    "Popen", "run", "call", "check_call", "check_output", "getoutput",
    "getstatusoutput",
):
    if hasattr(subprocess, _name):
        setattr(subprocess, _name, _deny_process)
for _name in dir(os):
    if _name == "system" or _name == "popen" or _name.startswith("spawn") or _name.startswith("exec"):
        try:
            setattr(os, _name, _deny_process)
        except (AttributeError, TypeError):
            pass
"#,
    )
    .map_err(|error| format!("failed to write Python network guard: {error}"))?;
    std::fs::write(
        &node_preload,
        r#"
"use strict";
const networkMessage = "court-jester network access denied";
const processMessage = "court-jester process spawn denied";
const denyNetwork = () => { throw new Error(networkMessage); };
const denyProcess = () => { throw new Error(processMessage); };
function patch(object, names, replacement) {
  if (!object) return;
  for (const name of names) {
    if (typeof object[name] === "function") object[name] = replacement;
  }
}
for (const moduleName of ["net", "tls", "dgram", "dns", "http", "https"]) {
  try {
    const module = require(moduleName);
    patch(module, [
      "connect", "createConnection", "createServer", "createSocket",
      "lookup", "lookupService", "resolve", "resolve4", "resolve6",
      "resolveAny", "resolveCaa", "resolveCname", "resolveMx",
      "resolveNaptr", "resolveNs", "resolvePtr", "resolveSoa",
      "resolveSrv", "resolveTxt", "reverse", "request", "get",
    ], denyNetwork);
    if (module.promises) {
      patch(module.promises, [
        "lookup", "lookupService", "resolve", "resolve4", "resolve6",
        "resolveAny", "resolveCaa", "resolveCname", "resolveMx",
        "resolveNaptr", "resolveNs", "resolvePtr", "resolveSoa",
        "resolveSrv", "resolveTxt", "reverse",
      ], denyNetwork);
    }
  } catch (_) {}
}
try {
  const childProcess = require("child_process");
  patch(childProcess, [
    "spawn", "spawnSync", "exec", "execSync", "execFile", "execFileSync",
    "fork",
  ], denyProcess);
} catch (_) {}
try {
  const builtinModule = require("module");
  if (typeof builtinModule.syncBuiltinESMExports === "function") {
    builtinModule.syncBuiltinESMExports();
  }
} catch (_) {}
try {
  if (globalThis.Bun) {
    for (const name of ["spawn", "spawnSync", "connect", "listen", "serve"]) {
      if (typeof globalThis.Bun[name] === "function") {
        globalThis.Bun[name] = name === "spawn" || name === "spawnSync" ? denyProcess : denyNetwork;
      }
    }
    if (typeof globalThis.Bun.fetch === "function") globalThis.Bun.fetch = denyNetwork;
  }
} catch (_) {}
try {
  const workerThreads = require("worker_threads");
  if (typeof workerThreads.Worker === "function") {
    workerThreads.Worker = function CourtJesterBlockedWorker() {
      return denyProcess();
    };
    const builtinModule = require("module");
    if (typeof builtinModule.syncBuiltinESMExports === "function") {
      builtinModule.syncBuiltinESMExports();
    }
  }
} catch (_) {}
globalThis.fetch = denyNetwork;
globalThis.WebSocket = function CourtJesterBlockedWebSocket() { denyNetwork(); };
globalThis.__COURT_JESTER_NETWORK_GUARD__ = true;
"#,
    )
    .map_err(|error| format!("failed to write Node network guard: {error}"))?;
    std::fs::write(
        &instrumentation_preload,
        r#"
"use strict";
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const target = process.env.COURT_JESTER_INSTRUMENT_TARGET;
const payload = process.env.COURT_JESTER_INSTRUMENT_PAYLOAD;
if (target && payload) {
  function canonicalize(filename) {
    try { return fs.realpathSync(filename); } catch { return path.resolve(filename); }
  }
  const targetPath = canonicalize(target);
  const originalReadFileSync = fs.readFileSync.bind(fs);
  const originalReadFile = fs.readFile.bind(fs);
  const source = originalReadFileSync(payload);
  if (globalThis.Bun && typeof globalThis.Bun.plugin === "function") {
    const escapedTargetPath = targetPath.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    const loader = targetPath.endsWith(".tsx")
      ? "tsx"
      : targetPath.endsWith(".jsx")
        ? "jsx"
        : targetPath.endsWith(".js") || targetPath.endsWith(".mjs") || targetPath.endsWith(".cjs")
          ? "js"
          : "ts";
    globalThis.Bun.plugin({
      name: "court-jester-instrumentation",
      setup(build) {
        build.onLoad({ filter: new RegExp(`^${escapedTargetPath}$`) }, () => ({
          contents: source.toString("utf8"),
          loader,
        }));
      },
    });
  }
  function normalized(value) {
    try {
      if (value instanceof URL) value = fileURLToPath(value);
      if (Buffer.isBuffer(value)) value = value.toString();
      return typeof value === "string" ? canonicalize(value) : "";
    } catch {
      return "";
    }
  }
  function rendered(options) {
    const encoding = typeof options === "string" ? options : options?.encoding;
    return encoding ? source.toString(encoding) : Buffer.from(source);
  }
  fs.readFileSync = function courtJesterReadFileSync(filename, options) {
    return normalized(filename) === targetPath
      ? rendered(options)
      : originalReadFileSync(filename, options);
  };
  fs.readFile = function courtJesterReadFile(filename, options, callback) {
    if (typeof options === "function") {
      callback = options;
      options = undefined;
    }
    if (normalized(filename) !== targetPath) {
      return originalReadFile(filename, options, callback);
    }
    queueMicrotask(() => callback(null, rendered(options)));
  };
  if (fs.promises?.readFile) {
    const originalPromiseReadFile = fs.promises.readFile.bind(fs.promises);
    fs.promises.readFile = async function courtJesterPromiseReadFile(filename, options) {
      return normalized(filename) === targetPath
        ? rendered(options)
        : originalPromiseReadFile(filename, options);
    };
  }
  try {
    const builtinModule = require("node:module");
    builtinModule.syncBuiltinESMExports();
    if (
      typeof builtinModule.register === "function" &&
      !process.env.COURT_JESTER_TYPESCRIPT_MODULE &&
      process.env.COURT_JESTER_INSTRUMENT_LOADER_PID !== String(process.pid)
    ) {
      process.env.COURT_JESTER_INSTRUMENT_LOADER_PID = String(process.pid);
      const hookSource = `
        import fs from "node:fs";
        import path from "node:path";
        import { fileURLToPath } from "node:url";
        const canonicalize = (p) => { try { return fs.realpathSync(p); } catch { return path.resolve(p); } };
        const targetPath = canonicalize(process.env.COURT_JESTER_INSTRUMENT_TARGET);
        const source = fs.readFileSync(process.env.COURT_JESTER_INSTRUMENT_PAYLOAD);
        export async function load(url, context, nextLoad) {
          const loaded = await nextLoad(url, context);
          if (!url.startsWith("file:") || canonicalize(fileURLToPath(url)) !== targetPath) {
            return loaded;
          }
          return { ...loaded, source };
        }
      `;
      builtinModule.register(
        `data:text/javascript,${encodeURIComponent(hookSource)}`,
        pathToFileURL(__filename).href,
      );
    }
  } catch {}
}
"#,
    )
    .map_err(|error| format!("failed to write instrumentation preload: {error}"))?;
    std::fs::write(
        &vitest_coordinator,
        r#"
import { pathToFileURL } from "node:url";

const [entrypoint, guard, instrumentation, ...args] = process.argv.slice(2);
if (!entrypoint || !guard || !instrumentation) {
  throw new Error("court-jester Vitest coordinator requires an entrypoint, worker guard, and instrumentation preload");
}
await import(pathToFileURL(instrumentation).href);
const preload = `--require=${guard} --require=${instrumentation}`;
process.env.NODE_OPTIONS = process.env.NODE_OPTIONS
  ? `${preload} ${process.env.NODE_OPTIONS}`
  : preload;
process.argv = [process.execPath, entrypoint, ...args];
await import(pathToFileURL(entrypoint).href);
"#,
    )
    .map_err(|error| format!("failed to write Vitest coordinator: {error}"))?;
    std::fs::write(
        &portable_vitest_coordinator,
        r#"
import { fileURLToPath, pathToFileURL } from "node:url";
import fs from "node:fs";
import path from "node:path";

const [vitestModule, typescriptModule, testFile, guard, instrumentation, ...extraFilters] = process.argv.slice(2);
const workspaceRoot = process.env.COURT_JESTER_WORKSPACE_ROOT || "/workspace";
if (!vitestModule || !typescriptModule || !testFile || !guard || !instrumentation) {
  throw new Error("court-jester portable Vitest coordinator requires runner, compiler, test, guard, and instrumentation paths");
}
await import(pathToFileURL(instrumentation).href);
const typescriptNamespace = await import(pathToFileURL(typescriptModule).href);
let vitestNamespace = {};
let vitestImportError;
try {
  vitestNamespace = await import(pathToFileURL(vitestModule).href);
} catch (error) {
  vitestImportError = error;
}
let declaredVitestVersion = "0";
try {
  const vitestRoot = path.dirname(path.dirname(fs.realpathSync(vitestModule)));
  declaredVitestVersion = JSON.parse(
    fs.readFileSync(path.join(vitestRoot, "package.json"), "utf8"),
  ).version || "0";
} catch {}
const startVitest = vitestNamespace.startVitest;
const vitestMajor = Number.parseInt(
  String(vitestNamespace.version || declaredVitestVersion).split(".", 1)[0],
  10,
);
const ts = typescriptNamespace.default || typescriptNamespace;
let compilerOptions = {};
const configPath = ts.findConfigFile(process.cwd(), ts.sys.fileExists, "tsconfig.json");
if (configPath) {
  const loaded = ts.readConfigFile(configPath, ts.sys.readFile);
  if (!loaded.error) {
    compilerOptions = ts.parseJsonConfigFileContent(
      loaded.config,
      ts.sys,
      path.dirname(configPath),
    ).options;
  }
}
Object.assign(compilerOptions, {
  module: ts.ModuleKind.ESNext,
  target: ts.ScriptTarget.ES2022,
  moduleResolution: ts.ModuleResolutionKind.Bundler,
  experimentalDecorators: true,
  emitDecoratorMetadata: false,
  useDefineForClassFields: false,
  sourceMap: false,
  inlineSourceMap: true,
  inlineSources: true,
  verbatimModuleSyntax: false,
  importsNotUsedAsValues: ts.ImportsNotUsedAsValues.Remove,
  preserveValueImports: false,
});
function resolveWorkspaceFile(base) {
  for (const candidate of [
    base,
    `${base}.ts`,
    `${base}.tsx`,
    `${base}.js`,
    path.join(base, "index.ts"),
    path.join(base, "index.tsx"),
    path.join(base, "index.js"),
  ]) {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate;
  }
  return null;
}
function workspacePackageMap(workspace) {
  const packages = new Map();
  for (const parent of ["packages", "apps"]) {
    const directory = path.join(workspace, parent);
    if (!fs.existsSync(directory)) continue;
    for (const name of fs.readdirSync(directory)) {
      const root = path.join(directory, name);
      const manifestPath = path.join(root, "package.json");
      if (!fs.existsSync(manifestPath)) continue;
      try {
        const manifest = JSON.parse(fs.readFileSync(manifestPath, "utf8"));
        if (typeof manifest.name === "string") packages.set(manifest.name, root);
      } catch {}
    }
  }
  return packages;
}
const workspacePackages = workspacePackageMap(workspaceRoot);
function mockedModulesInTest(filename) {
  let source = "";
  try {
    source = fs.readFileSync(filename, "utf8");
  } catch {
    return new Set();
  }
  const modules = new Set();
  const mockCall = /\b(?:vi\s*\.\s*)?mock\s*\(\s*(['"])([^'"]+)\1/g;
  for (const match of source.matchAll(mockCall)) modules.add(match[2]);
  return modules;
}
const mockedModules = mockedModulesInTest(testFile);
function exportedDeclarationName(statement, exportedName) {
  if (ts.isFunctionDeclaration(statement) || ts.isClassDeclaration(statement)
      || ts.isEnumDeclaration(statement)) {
    const exported = statement.modifiers?.some(
      (modifier) => modifier.kind === ts.SyntaxKind.ExportKeyword,
    );
    return exported && statement.name?.text === exportedName
      ? exportedName
      : null;
  }
  if (ts.isVariableStatement(statement)
      && statement.modifiers?.some(
        (modifier) => modifier.kind === ts.SyntaxKind.ExportKeyword,
      )) {
    return statement.declarationList.declarations.some(
      (declaration) => ts.isIdentifier(declaration.name)
        && declaration.name.text === exportedName,
    ) ? exportedName : null;
  }
  return null;
}
function relativeExportFile(importer, specifier) {
  if (!specifier.startsWith(".")) return null;
  return resolveWorkspaceFile(path.resolve(path.dirname(importer), specifier));
}
function findExportedSymbol(filename, exportedName, visited = new Set()) {
  const key = `${filename}\0${exportedName}`;
  if (visited.has(key)) return null;
  visited.add(key);
  let source;
  try {
    source = fs.readFileSync(filename, "utf8");
  } catch {
    return null;
  }
  const parsed = ts.createSourceFile(
    filename,
    source,
    ts.ScriptTarget.Latest,
    true,
    filename.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  for (const statement of parsed.statements) {
    if (exportedDeclarationName(statement, exportedName)) {
      return { filename, importedName: exportedName };
    }
    if (!ts.isExportDeclaration(statement)) continue;
    const moduleName = statement.moduleSpecifier
      && ts.isStringLiteral(statement.moduleSpecifier)
      ? statement.moduleSpecifier.text
      : null;
    const target = moduleName ? relativeExportFile(filename, moduleName) : null;
    if (statement.exportClause && ts.isNamedExports(statement.exportClause)) {
      for (const element of statement.exportClause.elements) {
        if (element.name.text !== exportedName) continue;
        const importedName = element.propertyName?.text || element.name.text;
        return target
          ? { filename: target, importedName }
          : { filename, importedName };
      }
    } else if (!statement.exportClause && target) {
      const resolved = findExportedSymbol(target, exportedName, visited);
      if (resolved) return resolved;
    }
  }
  return null;
}
function narrowWorkspaceImports(source, filename) {
  const parsed = ts.createSourceFile(
    filename,
    source,
    ts.ScriptTarget.Latest,
    true,
    filename.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  const replacements = [];
  for (const statement of parsed.statements) {
    if (!ts.isImportDeclaration(statement)
        || !ts.isStringLiteral(statement.moduleSpecifier)
        || !statement.importClause
        || statement.importClause.isTypeOnly
        || !statement.importClause.namedBindings
        || !ts.isNamedImports(statement.importClause.namedBindings)) {
      continue;
    }
    const packageRoot = workspacePackages.get(statement.moduleSpecifier.text);
    if (mockedModules.has(statement.moduleSpecifier.text)) continue;
    if (!packageRoot) continue;
    const manifest = JSON.parse(
      fs.readFileSync(path.join(packageRoot, "package.json"), "utf8"),
    );
    const sourceEntry = typeof manifest.source === "string"
      ? manifest.source
      : "src/index.ts";
    const entrypoint = resolveWorkspaceFile(path.resolve(packageRoot, sourceEntry));
    if (!entrypoint) continue;
    const runtimeImports = statement.importClause.namedBindings.elements.filter(
      (element) => !element.isTypeOnly,
    );
    const resolved = runtimeImports.map((element) => ({
      element,
      target: findExportedSymbol(
        entrypoint,
        element.propertyName?.text || element.name.text,
      ),
    }));
    if (resolved.some((entry) => !entry.target)) continue;
    const byTarget = new Map();
    for (const { element, target } of resolved) {
      const imports = byTarget.get(target.filename) || [];
      const localName = element.name.text;
      imports.push(target.importedName === localName
        ? target.importedName
        : `${target.importedName} as ${localName}`);
      byTarget.set(target.filename, imports);
    }
    const replacement = [...byTarget].map(([target, imports]) =>
      `import { ${imports.join(", ")} } from ${JSON.stringify(target)};`
    ).join("\n");
    replacements.push({
      start: statement.getStart(parsed),
      end: statement.end,
      replacement,
    });
  }
  let narrowed = source;
  for (const replacement of replacements.reverse()) {
    narrowed = narrowed.slice(0, replacement.start)
      + replacement.replacement
      + narrowed.slice(replacement.end);
  }
  return narrowed;
}

const workspaceResolver = {
  name: "court-jester-workspace-resolver",
  enforce: "pre",
  resolveId(specifier) {
    for (const [packageName, packageRoot] of workspacePackages) {
      if (specifier === packageName) {
        const manifest = JSON.parse(
          fs.readFileSync(path.join(packageRoot, "package.json"), "utf8"),
        );
        const sourceEntry = typeof manifest.source === "string" ? manifest.source : "src/index.ts";
        return resolveWorkspaceFile(path.resolve(packageRoot, sourceEntry));
      }
      if (specifier.startsWith(`${packageName}/`)) {
        return resolveWorkspaceFile(
          path.join(packageRoot, specifier.slice(packageName.length + 1)),
        );
      }
    }
    return null;
  },
};
const transform = {
  name: "court-jester-typescript-transform",
  enforce: "pre",
  transform(source, id) {
    const withoutQuery = id.split("?", 1)[0];
    const filename = withoutQuery.startsWith("file:")
      ? fileURLToPath(withoutQuery)
      : withoutQuery;
    if (!(filename === workspaceRoot || filename.startsWith(`${workspaceRoot}${path.sep}`))
        || filename.endsWith(".d.ts")
        || !/\.[cm]?[jt]sx?$/.test(filename)) {
      return null;
    }
    if (!/\.[cm]?tsx?$/.test(filename)) {
      return { code: source, map: null };
    }
    const output = ts.transpileModule(narrowWorkspaceImports(source, filename), {
      compilerOptions,
      fileName: filename,
      reportDiagnostics: false,
    });
    return { code: output.outputText, map: null };
  },
};
const preload = `--require=${guard}`;
process.env.NODE_OPTIONS = process.env.NODE_OPTIONS
  ? `${preload} ${process.env.NODE_OPTIONS}`
  : preload;
const normalizedTestFile = path.isAbsolute(testFile)
  ? path.relative(workspaceRoot, testFile)
  : testFile;
const filters = [normalizedTestFile, ...extraFilters];
const options = {
  run: true,
  reporters: ["json"],
  cache: false,
  threads: false,
  pool: "forks",
  maxWorkers: 1,
  minWorkers: 1,
};
const viteOverrides = {
  root: process.cwd(),
  esbuild: false,
  cacheDir: "/tmp/court-jester-vite",
  plugins: [workspaceResolver, transform],
};
async function runVitest(overrides) {
  if (vitestImportError) throw vitestImportError;
  if (typeof startVitest !== "function") {
    throw new Error("the selected Vitest package does not export startVitest");
  }
  return vitestMajor >= 1
    ? startVitest("test", filters, options, overrides)
    : startVitest(filters, options, overrides);
}
function capturedWrite(chunks, chunk, encoding, callback) {
  chunks.push(Buffer.isBuffer(chunk) ? chunk.toString() : String(chunk));
  const completed = typeof encoding === "function" ? encoding : callback;
  if (typeof completed === "function") completed();
  return true;
}
async function captureVitest(overrides) {
  const previousExitCode = process.exitCode;
  const stdoutWrite = process.stdout.write;
  const stderrWrite = process.stderr.write;
  const stdout = [];
  const stderr = [];
  process.exitCode = 0;
  process.stdout.write = (chunk, encoding, callback) =>
    capturedWrite(stdout, chunk, encoding, callback);
  process.stderr.write = (chunk, encoding, callback) =>
    capturedWrite(stderr, chunk, encoding, callback);
  let result;
  let error;
  try {
    result = await runVitest(overrides);
  } catch (caught) {
    error = caught;
  } finally {
    process.stdout.write = stdoutWrite;
    process.stderr.write = stderrWrite;
  }
  const exitCode = Number(process.exitCode || 0);
  process.exitCode = previousExitCode;
  return {
    result,
    error,
    exitCode,
    stdout: stdout.join(""),
    stderr: stderr.join(""),
  };
}
function collectedTestCount(output) {
  let count = 0;
  for (const match of output.matchAll(/"numTotalTests"\s*:\s*(\d+)/g)) {
    count = Math.max(count, Number(match[1]));
  }
  return count;
}
function nativeToolchainFailure(error) {
  const message = String(error?.stack || error || "");
  return [
    "another platform",
    "@rollup/rollup-",
    "@esbuild/",
    "invalid ELF header",
    "Exec format Error",
    "Exec format error",
    "not a valid Win32 application",
    "wrong architecture",
  ].some((fragment) => message.includes(fragment));
}
function matchingRunnerFailure(error) {
  const message = String(error?.stack || error || "");
  return nativeToolchainFailure(error) || [
    "Vitest failed to access its internal state",
    "Vitest was initialized with native Node instead of Vite Node",
    "customEqualityTesters",
    "workerState.config",
  ].some((fragment) => message.includes(fragment));
}
function completedVitestAttempt(attempt) {
  return !attempt.error
    && attempt.result !== false
    && (attempt.exitCode === 0 || collectedTestCount(attempt.stdout) > 0);
}
function publishVitestAttempt(attempt) {
  if (attempt.stdout) process.stdout.write(attempt.stdout);
  if (attempt.stderr) process.stderr.write(attempt.stderr);
  process.exitCode = attempt.result === false ? 1 : attempt.exitCode;
}
function matchingRunnerModule() {
  const vitestRoot = path.dirname(path.dirname(fs.realpathSync(vitestModule)));
  const runnerRoots = [
    path.join(vitestRoot, "node_modules", "@vitest", "runner"),
    path.join(path.dirname(vitestRoot), "@vitest", "runner"),
  ];
  for (const root of runnerRoots) {
    for (const entry of ["dist/index.js", "dist/index.mjs"]) {
      const candidate = path.join(root, entry);
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate;
    }
  }
  throw new Error(
    `matching @vitest/runner is unavailable beside ${fs.realpathSync(vitestModule)}`,
  );
}
function errorText(error) {
  return String(error?.stack || error?.message || error || "unknown test runner error");
}
function assertionStatus(task) {
  if (task.mode === "skip" || task.mode === "todo") return "pending";
  if (task.result?.state === "pass") return "passed";
  if (task.result?.state === "skip" || task.result?.state === "todo") return "pending";
  return "failed";
}
function collectAssertions(task, ancestors, assertions) {
  if (task.type === "test") {
    const status = assertionStatus(task);
    assertions.push({
      ancestorTitles: ancestors,
      title: task.name,
      fullName: [...ancestors, task.name].join(" "),
      status,
      duration: task.result?.duration,
      failureMessages: (task.result?.errors || []).map(errorText),
    });
    return;
  }
  const nextAncestors = task.type === "suite" && ancestors.length > 0
    ? [...ancestors, task.name]
    : task.type === "suite" && task.tasks
      ? [task.name]
      : ancestors;
  for (const child of task.tasks || []) {
    collectAssertions(child, nextAncestors, assertions);
  }
}
function collectSuiteErrors(task, errors) {
  if (task.type !== "test" && task.result?.state === "fail") {
    const taskErrors = (task.result?.errors || []).map(errorText);
    if (taskErrors.length > 0) {
      errors.push(...taskErrors);
    } else {
      errors.push(`suite ${task.name} failed`);
    }
  }
  for (const child of task.tasks || []) collectSuiteErrors(child, errors);
}
function directVitestSummary(files) {
  const testResults = files.map((file) => {
    const assertionResults = [];
    const suiteErrors = [];
    for (const task of file.tasks || []) {
      collectAssertions(task, [], assertionResults);
      collectSuiteErrors(task, suiteErrors);
    }
    const fileErrors = [...(file.result?.errors || []).map(errorText), ...suiteErrors];
    const failed = file.result?.state === "fail"
      || fileErrors.length > 0
      || assertionResults.some((assertion) => assertion.status === "failed");
    return {
      assertionResults,
      startTime: file.result?.startTime,
      endTime: file.result?.startTime && file.result?.duration
        ? file.result.startTime + file.result.duration
        : undefined,
      status: failed ? "failed" : "passed",
      message: fileErrors.join("\n"),
      name: file.filepath || file.name,
    };
  });
  const assertions = testResults.flatMap((result) => result.assertionResults);
  const failedTests = assertions.filter((assertion) => assertion.status === "failed").length;
  const passedTests = assertions.filter((assertion) => assertion.status === "passed").length;
  const pendingTests = assertions.length - failedTests - passedTests;
  const failedSuites = testResults.filter((result) => result.status === "failed").length;
  const passedSuites = testResults.length - failedSuites;
  return {
    numTotalTestSuites: testResults.length,
    numPassedTestSuites: passedSuites,
    numFailedTestSuites: failedSuites,
    numPendingTestSuites: 0,
    numTotalTests: assertions.length,
    numPassedTests: passedTests,
    numFailedTests: failedTests,
    numPendingTests: pendingTests,
    success: assertions.length > 0 && failedTests === 0 && failedSuites === 0,
    testResults,
  };
}
function initializationSummary(error) {
  return {
    numTotalTestSuites: 1,
    numPassedTestSuites: 0,
    numFailedTestSuites: 1,
    numPendingTestSuites: 0,
    numTotalTests: 0,
    numPassedTests: 0,
    numFailedTests: 0,
    numPendingTests: 0,
    success: false,
    testResults: [{
      assertionResults: [],
      status: "failed",
      message: errorText(error),
      name: testFile,
    }],
  };
}
async function runDirectVitest() {
  try {
    if (extraFilters.length > 0) {
      throw new Error(
        `matching package runner cannot preserve Vitest filters: ${extraFilters.join(" ")}`,
      );
    }
    const runnerNamespace = await import(pathToFileURL(matchingRunnerModule()).href);
    if (typeof runnerNamespace.startTests !== "function") {
      throw new Error("matching @vitest/runner does not export startTests");
    }
    const config = {
      root: process.cwd(),
      setupFiles: [],
      passWithNoTests: false,
      allowOnly: true,
      sequence: { seed: 1, hooks: "list", setupFiles: "list" },
      maxConcurrency: 1,
      testTimeout: 5000,
      hookTimeout: 10000,
      retry: 0,
      clearMocks: false,
      mockReset: false,
      restoreMocks: false,
      unstubGlobals: false,
      unstubEnvs: false,
      fakeTimers: {},
      expect: {},
    };
    globalThis.__vitest_worker__ = {
      config,
      environment: { name: "node", options: null },
      filepath: testFile,
      moduleCache: new Map(),
      providedContext: {},
      durations: { environment: 0, prepare: 0 },
      onCancel: new Promise(() => {}),
      rpc: {},
    };
    let importSequence = 0;
    const runner = {
      config,
      importFile(filepath) {
        const absolute = path.isAbsolute(filepath) ? filepath : path.resolve(filepath);
        importSequence += 1;
        return import(`${pathToFileURL(absolute).href}?court_jester=${importSequence}`);
      },
    };
    const files = await runnerNamespace.startTests([testFile], runner);
    const summary = directVitestSummary(files);
    process.stdout.write(`${JSON.stringify(summary)}\n`);
    process.exitCode = summary.success ? 0 : 1;
  } catch (error) {
    process.stdout.write(`${JSON.stringify(initializationSummary(error))}\n`);
    process.exitCode = 1;
  }
}

let attempt = await captureVitest(viteOverrides);
if (completedVitestAttempt(attempt)) {
  publishVitestAttempt(attempt);
} else {
  const firstFailure = attempt.error
    || `${attempt.stderr}\n${attempt.stdout}`;
  if (!nativeToolchainFailure(firstFailure)) {
    publishVitestAttempt(attempt);
    if (attempt.error) throw attempt.error;
  } else {
    process.stderr.write(
      "court-jester project config requires a host-incompatible native dependency; retrying without project config\n",
    );
    attempt = await captureVitest({ ...viteOverrides, configFile: false });
    if (completedVitestAttempt(attempt)) {
      publishVitestAttempt(attempt);
    } else {
      const secondFailure = attempt.error
        || `${attempt.stderr}\n${attempt.stdout}`;
      if (vitestMajor >= 1 && matchingRunnerFailure(secondFailure)) {
        process.stderr.write(
          "court-jester native Vitest dependencies are incompatible with the isolated runtime; using the matching package runner\n",
        );
        process.exitCode = 0;
        await runDirectVitest();
      } else {
        publishVitestAttempt(attempt);
        if (attempt.error) throw attempt.error;
        process.exitCode = 1;
      }
    }
  }
}
"#,
    )
    .map_err(|error| format!("failed to write portable Vitest coordinator: {error}"))?;
    std::fs::write(
        &typescript_loader,
        r#"
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const typescriptModule = process.env.COURT_JESTER_TYPESCRIPT_MODULE;
if (!typescriptModule) {
  throw new Error("court-jester TypeScript loader requires COURT_JESTER_TYPESCRIPT_MODULE");
}
const typescriptNamespace = await import(pathToFileURL(typescriptModule).href);
const ts = typescriptNamespace.default || typescriptNamespace;
const compilerOptionsByDirectory = new Map();
function canonicalPath(filename) {
  try {
    return fs.realpathSync(filename);
  } catch {
    return path.resolve(filename);
  }
}
const instrumentTarget = process.env.COURT_JESTER_INSTRUMENT_TARGET
  ? canonicalPath(process.env.COURT_JESTER_INSTRUMENT_TARGET)
  : null;
const instrumentPayload = process.env.COURT_JESTER_INSTRUMENT_PAYLOAD || null;

function compilerOptionsFor(filename) {
  const directory = path.dirname(filename);
  if (compilerOptionsByDirectory.has(directory)) {
    return compilerOptionsByDirectory.get(directory);
  }
  let compilerOptions = {};
  const configPath = ts.findConfigFile(directory, ts.sys.fileExists, "tsconfig.json");
  if (configPath) {
    const loaded = ts.readConfigFile(configPath, ts.sys.readFile);
    if (!loaded.error) {
      compilerOptions = ts.parseJsonConfigFileContent(
        loaded.config,
        ts.sys,
        path.dirname(configPath),
      ).options;
    }
  }
  Object.assign(compilerOptions, {
    module: ts.ModuleKind.ESNext,
    target: ts.ScriptTarget.ES2022,
    moduleResolution: ts.ModuleResolutionKind.Bundler,
    experimentalDecorators: true,
    emitDecoratorMetadata: false,
    useDefineForClassFields: false,
    sourceMap: false,
    inlineSourceMap: true,
    inlineSources: true,
    verbatimModuleSyntax: true,
    importsNotUsedAsValues: ts.ImportsNotUsedAsValues.Preserve,
    preserveValueImports: true,
  });
  compilerOptionsByDirectory.set(directory, compilerOptions);
  return compilerOptions;
}

export async function load(url, context, nextLoad) {
  if (!url.startsWith("file:")) return nextLoad(url, context);
  const filename = fileURLToPath(url);
  const isInstrumentTarget = instrumentTarget === canonicalPath(filename) && instrumentPayload;
  if (isInstrumentTarget && /\.[cm]?js$/.test(filename)) {
    const loaded = await nextLoad(url, context);
    return {
      ...loaded,
      source: fs.readFileSync(instrumentPayload, "utf8"),
    };
  }
  if (filename.endsWith(".json")) {
    const value = JSON.parse(fs.readFileSync(filename, "utf8"));
    return {
      format: "module",
      source: `export default ${JSON.stringify(value)};\n`,
      shortCircuit: true,
    };
  }
  if (filename.endsWith(".d.ts") || !/\.(?:[cm]?tsx?|[cm]?jsx)$/.test(filename)) {
    return nextLoad(url, context);
  }
  const source = isInstrumentTarget
    ? fs.readFileSync(instrumentPayload, "utf8")
    : fs.readFileSync(filename, "utf8");
  const output = ts.transpileModule(source, {
    compilerOptions: compilerOptionsFor(filename),
    fileName: filename,
    reportDiagnostics: false,
  });
  return {
    format: "module",
    source: output.outputText,
    shortCircuit: true,
  };
}
"#,
    )
    .map_err(|error| format!("failed to write TypeScript runtime loader: {error}"))?;
    Ok(NetworkGuard {
        _directory: directory,
        python_sitecustomize,
        node_preload,
        instrumentation_preload,
        instrumented_source: instrumented_source_path,
        vitest_coordinator,
        portable_vitest_coordinator,
        typescript_loader,
    })
}

fn prepend_env_value(env: &mut Vec<(String, String)>, key: &str, prefix: &str) {
    if let Some((_, value)) = env.iter_mut().find(|(name, _)| name == key) {
        if value.is_empty() {
            *value = prefix.to_string();
        } else {
            *value = format!("{prefix}:{}", value);
        }
    } else {
        env.push((key.to_string(), prefix.to_string()));
    }
}

pub(super) fn apply_network_guard(
    env: &mut Vec<(String, String)>,
    language: &Language,
    guard: &NetworkGuard,
) {
    match language {
        Language::Python => {
            prepend_env_value(
                env,
                "PYTHONPATH",
                guard
                    .python_sitecustomize
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new("."))
                    .to_string_lossy()
                    .as_ref(),
            );
        }
        Language::TypeScript => {
            let preload = format!("--require={}", guard.node_preload.display());
            if let Some((_, value)) = env.iter_mut().find(|(name, _)| name == "NODE_OPTIONS") {
                *value = format!("{preload} {value}");
            } else {
                env.push(("NODE_OPTIONS".into(), preload));
            }
        }
    }
}
