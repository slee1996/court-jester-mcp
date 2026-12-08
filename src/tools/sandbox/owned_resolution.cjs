"use strict";
// One logical-source mapping for Node ESM, CommonJS, and Bun. Every mapped
// destination belongs to the disposable workspace; there is no host fallback.
const fs = require("node:fs");
const path = require("node:path");
const { fileURLToPath, pathToFileURL } = require("node:url");
const Module = require("node:module");
const policy = JSON.parse(process.env.COURT_JESTER_NODE_OWNERSHIP || "{}");
function canonical(value) {
  try { return fs.realpathSync(value); } catch { return path.resolve(value); }
}
function contains(root, value) {
  const relative = path.relative(root, value);
  return relative === "" || (!relative.startsWith(".." + path.sep) && relative !== ".." && !path.isAbsolute(relative));
}
const rootValue = process.env.COURT_JESTER_NODE_OVERLAY_ROOT;
const root = rootValue ? canonical(rootValue) : undefined;
const origins = (policy.source_roots || []).map(canonical).sort((a, b) => b.length - a.length);
const dependencyRoots = root ? (policy.dependency_object_paths || []).map(value => canonical(path.resolve(root, value))) : [];
function mapSource(specifier) {
  if (!root || typeof specifier !== "string") return undefined;
  let url;
  if (specifier.startsWith("file:")) url = new URL(specifier);
  else if (path.isAbsolute(specifier)) url = pathToFileURL(specifier);
  else return undefined;
  const source = canonical(fileURLToPath(url));
  if (contains(root, source)) return undefined;
  for (const origin of origins) {
    if (!contains(origin, source)) continue;
    const destination = canonical(path.resolve(root, path.relative(origin, source)));
    if (!contains(root, destination)) throw new Error("owned import destination escapes its workspace");
    const mapped = pathToFileURL(destination);
    mapped.search = url.search;
    mapped.hash = url.hash;
    return mapped.href;
  }
  return undefined;
}
function dependencyImporter(value) {
  if (!value) return false;
  const candidate = canonical(value);
  return candidate.split(path.sep).includes("node_modules")
    || dependencyRoots.some(directory => contains(directory, candidate));
}
module.exports = { mapSource, dependencyImporter };
const installed = Symbol.for("court-jester.owned-resolution");
if (root && !globalThis[installed]) {
  globalThis[installed] = true;
  const resolve = Module._resolveFilename;
  Module._resolveFilename = function (request, parent, ...rest) {
    const mapped = mapSource(request);
    let filename = mapped ? fileURLToPath(mapped) : request;
    // Canonicalize owned aliases before the runtime assigns CommonJS identity.
    // URL namespace paths and filesystem imports must share one receiver/module.
    if (typeof filename === "string" && path.isAbsolute(filename)) {
      const normalized = canonical(filename);
      if (contains(root, normalized)) filename = normalized;
    }
    return resolve.call(this, filename, parent, ...rest);
  };
  if (globalThis.Bun && typeof globalThis.Bun.plugin === "function") {
    globalThis.Bun.plugin({
      name: "court-jester-owned-resolution",
      setup(build) {
        build.onResolve({ filter: /.*/ }, arguments_ => {
          const mapped = mapSource(arguments_.path);
          // Bun joins namespace + ":" + path. Preserve the complete file URL
          // (including "//") so it loads the native file and keeps its identity.
          return mapped ? { namespace: "file", path: mapped.slice("file:".length) } : undefined;
        });
      },
    });
  } else if (process.env.COURT_JESTER_NODE_OWNERSHIP_HELPER
      && typeof Module.register === "function"
      && require("node:worker_threads").isMainThread) {
    // Ownership-only resolution also applies to strict portability probes.
    // No format, syntax, package, or load behavior is changed here.
    const loader = `
      import { createRequire } from "node:module";
      const filename = process.env.COURT_JESTER_NODE_OWNERSHIP_HELPER;
      const policy = createRequire(filename)(filename);
      export function resolve(specifier, context, nextResolve) {
        return nextResolve(policy.mapSource(specifier) || specifier, context);
      }
    `;
    Module.register("data:text/javascript," + encodeURIComponent(loader), pathToFileURL(__filename));
  }
}
