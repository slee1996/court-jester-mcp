//! Reviewed, versioned callable contracts shared by deterministic and native engines.
//! The Python adapter owns admission, binding and oracle evaluation for every engine.
use crate::types::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

const RUNNER: &str = include_str!("contracts/runner.py");
const SENTINEL: &str = "CJ_CONTRACT_RESULT ";
pub const CONTRACT_SCHEMA: &str = include_str!("contracts/schema.json");

#[derive(Debug, Clone)]
pub struct ContractOptions {
    pub engine: String,
    pub seed: u64,
    pub max_calls: u64,
    /// A previous failure's {path,args}, replayed without search or shrinking.
    pub replay: Option<Value>,
}

impl Default for ContractOptions {
    fn default() -> Self {
        Self {
            engine: "deterministic".into(),
            seed: 1,
            max_calls: 1000,
            replay: None,
        }
    }
}

fn inconclusive(reason: impl Into<String>, options: &ContractOptions) -> Value {
    json!({"schema_version":1,"verdict":"inconclusive","reason":reason.into(),
        "calls":0,"admitted_calls":0,"completed_invocations":0,"evaluated_oracles":0,"rejected_calls":0,"surfaces":[],"failure":null,
        "engine":{"requested":options.engine,"version":null,"interpreter":null},
        "seed":options.seed,"max_calls":options.max_calls})
}

async fn launch(context: &ExecutionContext, limits: SandboxOptions<'_>, payload: &Value) -> Value {
    let literal = serde_json::to_string(&payload.to_string()).expect("JSON string is serializable");
    let harness = HarnessSpec {
        kind: HarnessKind::Standalone,
        runtime: HarnessRuntime::Python,
        test_adapter: None,
        source_mode: SourceMode::Python,
        artifact: HarnessArtifact::Generated {
            code: format!("{RUNNER}\nmain(json.loads({literal}))\n"),
            relative_path: ".court_jester_contract_runner.py".into(),
        },
        args: vec![],
        network: limits.network_policy,
    };
    let execution = super::sandbox::execute_harness(context, harness, limits).await;
    let mut report = execution
        .process
        .stdout
        .lines()
        .rev()
        .find_map(|line| {
            line.strip_prefix(SENTINEL)
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
        })
        .unwrap_or_else(|| {
            json!({"schema_version":1,"verdict":"inconclusive",
        "reason":"contract runtime did not produce a result","calls":0,"admitted_calls":0,
        "rejected_calls":0,"completed_invocations":0,"evaluated_oracles":0,"surfaces":[],"failure":null,
        "engine":{"requested":payload["engine"],"version":null,"interpreter":null},
        "seed":payload["seed"],"max_calls":payload["max_calls"]})
        });
    // Preserve native-engine stderr and bounded-process termination instead of
    // interpreting an unavailable interpreter or an infrastructure crash as a bug.
    report["process"] = serde_json::to_value(&execution.process).unwrap_or(Value::Null);
    report["diagnostics"] = serde_json::to_value(&execution.diagnostics).unwrap_or(Value::Null);
    if execution.process.timed_out || execution.process.memory_error {
        report["verdict"] = json!("inconclusive");
        report["reason"] = json!("contract runtime exceeded its process time or memory limit");
        report["failure"] = Value::Null;
    }
    report
}

/// Generate an unapproved review artifact from public AST surfaces and literal
/// doctest expectations. Candidate code is parsed, never imported by init.
pub async fn init_contract(
    file: &str,
    contract_file: &str,
    language: &Language,
    context: &ExecutionContext,
    limits: SandboxOptions<'_>,
) -> Result<Value, String> {
    if *language != Language::Python {
        return Ok(inconclusive(
            "contract initialization supports Python only",
            &ContractOptions::default(),
        ));
    }
    let source =
        std::fs::read_to_string(file).map_err(|e| format!("cannot read contract source: {e}"))?;
    let result = launch(context, limits, &json!({"mode":"init","source":source})).await;
    let Some(draft) = result.get("draft") else {
        return Ok(result);
    };
    use std::io::Write;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(contract_file)
        .map_err(|e| format!("cannot create new review artifact {contract_file}: {e}"))?;
    output
        .write_all(
            serde_json::to_string_pretty(draft)
                .map_err(|e| e.to_string())?
                .as_bytes(),
        )
        .and_then(|_| output.write_all(b"\n"))
        .map_err(|e| format!("cannot write review artifact: {e}"))?;
    Ok(
        json!({"schema_version":1,"verdict":"inconclusive","contract_file":contract_file,
        "approved":false,"callable_count":draft["callables"].as_array().map_or(0,Vec::len),
        "reason":"Review domains, constructor recipes and actual extracted examples; explicitly set approved=true before running."}),
    )
}

#[allow(clippy::too_many_arguments)]
pub async fn run_contract(
    file: &str,
    contract_file: &str,
    language: &Language,
    context: &ExecutionContext,
    limits: SandboxOptions<'_>,
    base_file: Option<&str>,
    base_project_dir: Option<&str>,
    options: &ContractOptions,
) -> Result<Value, String> {
    run_inner(
        file,
        contract_file,
        language,
        context,
        limits,
        base_file,
        base_project_dir,
        options,
        None,
    )
    .await
}

/// Source-aware entry point for verify's in-memory candidate/mutation callers.
#[allow(clippy::too_many_arguments)]
pub async fn run_contract_source(
    file: &str,
    contract_file: &str,
    language: &Language,
    context: &ExecutionContext,
    limits: SandboxOptions<'_>,
    base_file: Option<&str>,
    base_project_dir: Option<&str>,
    options: &ContractOptions,
    source: &str,
) -> Result<Value, String> {
    run_inner(
        file,
        contract_file,
        language,
        context,
        limits,
        base_file,
        base_project_dir,
        options,
        Some(source),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_inner(
    file: &str,
    contract_file: &str,
    language: &Language,
    context: &ExecutionContext,
    limits: SandboxOptions<'_>,
    base_file: Option<&str>,
    base_project_dir: Option<&str>,
    options: &ContractOptions,
    source: Option<&str>,
) -> Result<Value, String> {
    limits.validate()?;
    if *language != Language::Python {
        return Ok(inconclusive(
            "contract engines currently support Python only; TypeScript is unsupported",
            options,
        ));
    }
    if !matches!(
        options.engine.as_str(),
        "deterministic" | "hypothesis" | "atheris"
    ) {
        return Ok(inconclusive(
            format!("unsupported contract engine: {}", options.engine),
            options,
        ));
    }
    if options.max_calls == 0 {
        return Ok(inconclusive(
            "contract call budget must be nonzero",
            options,
        ));
    }
    let text =
        std::fs::read_to_string(contract_file).map_err(|e| format!("cannot read contract: {e}"))?;
    let contract: Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid contract JSON: {e}"))?;
    if contract["schema_version"] != 1 || contract["approved"] != true {
        return Ok(inconclusive(
            "schema_version=1 and explicit approved=true review are required",
            options,
        ));
    }
    let target =
        std::fs::canonicalize(file).map_err(|e| format!("cannot resolve candidate source: {e}"))?;
    let relative = target
        .strip_prefix(&context.workspace_root)
        .map_err(|_| "candidate source escapes execution workspace")?;
    let mut payload = json!({"mode":"run","contract":contract,"target":relative,
        "engine":options.engine,"seed":options.seed,"max_calls":options.max_calls,
        "replay":options.replay,"source_override":source,"candidate_root_from_artifact":true});
    let mut base_workspace = None;
    let mut base_fingerprint = None;
    match (base_file, base_project_dir) {
        (Some(file), Some(root)) => {
            if limits.runtime_profile == RuntimeProfile::Isolated {
                return Ok(inconclusive("isolated differential contracts require a second mounted owned tree; this profile is unsupported", options));
            }
            let base_context = crate::resolve_execution_context(ContextRequest {
                invocation_dir: &context.invocation_dir,
                explicit_project_dir: Some(Path::new(root)),
                target_file: Some(Path::new(file)),
                test_file: None,
                language: *language,
                virtual_file_path: None,
            })
            .map_err(|e| e.to_string())?;
            let owned = super::sandbox::OwnedWorkspace::new(&base_context, limits.runtime_profile)?;
            let canonical = std::fs::canonicalize(file).map_err(|e| e.to_string())?;
            let relative = canonical
                .strip_prefix(&base_context.workspace_root)
                .map_err(|_| "reference escapes project")?;
            payload["base"] = json!({"root":owned.root(),"path":relative});
            base_fingerprint = Some(tree_fingerprint(owned.root())?);
            base_workspace = Some(owned);
        }
        (None, None) => {}
        _ => return Err("--base-file and --base-project-dir must be supplied together".into()),
    }
    let mut report = launch(context, limits, &payload).await;
    report["contract_sha256"] = json!(format!("{:x}", Sha256::digest(text.as_bytes())));
    report["base_tree_sha256"] = json!(base_fingerprint);
    if let Some(owned) = &base_workspace {
        if Some(tree_fingerprint(owned.root())?) != base_fingerprint {
            report["verdict"] = json!("inconclusive");
            report["reason"] = json!("reference snapshot was modified during execution; differential evidence is invalid");
            report["failure"] = Value::Null;
        }
    }
    if let Some(failure) = report.get("failure").filter(|v| !v.is_null()) {
        let witness = json!({"path":failure["path"],"args":failure["args"]});
        let mut command: Vec<String> = vec![
            "court-jester".into(),
            "contract".into(),
            "run".into(),
            "--file".into(),
            file.into(),
            "--language".into(),
            "python".into(),
            "--contract-file".into(),
            contract_file.into(),
            "--engine".into(),
            "deterministic".into(),
            "--replay-json".into(),
            witness.to_string(),
        ];
        if let (Some(base), Some(root)) = (base_file, base_project_dir) {
            command.extend([
                "--base-file".into(),
                base.into(),
                "--base-project-dir".into(),
                root.into(),
            ]);
        }
        report["replay_argv"] = json!(command);
    }
    Ok(report)
}

fn tree_fingerprint(root: &Path) -> Result<String, String> {
    fn visit(root: &Path, path: &Path, hash: &mut Sha256) -> Result<(), String> {
        let mut entries = std::fs::read_dir(path)
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name();
            if matches!(
                name.to_str(),
                Some("__pycache__" | ".git" | ".venv" | "venv" | "node_modules")
            ) {
                continue;
            }
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            hash.update(
                path.strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .as_os_str()
                    .as_encoded_bytes(),
            );
            if kind.is_dir() {
                hash.update(b"directory\0");
                visit(root, &path, hash)?;
            } else if kind.is_file() {
                let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
                hash.update((bytes.len() as u64).to_le_bytes());
                hash.update(bytes);
            } else if kind.is_symlink() {
                hash.update(
                    std::fs::read_link(&path)
                        .map_err(|e| e.to_string())?
                        .as_os_str()
                        .as_encoded_bytes(),
                );
            }
        }
        Ok(())
    }
    let mut hash = Sha256::new();
    visit(root, root, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}
