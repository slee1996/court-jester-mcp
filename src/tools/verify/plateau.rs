//! Opt-in LLM plateau-escape seed proposal and execution stage.

use std::path::Path;
use std::time::Instant;

use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::tools::synthesize;
use crate::types::*;

use super::corpus::{corpus_inputs, parse_corpus, persist_corpus, PersistentCorpus};
use super::differential::generated_verifier_source;
use super::execute_stage::{
    execute_generated_harness, execute_stage_ok, finding_fails_execute_gate, parse_findings,
};
use super::VerifyOptions;

#[derive(Debug, Deserialize)]
struct LlmPlateauResponse {
    seeds: Vec<LlmSeedProposal>,
}

#[derive(Debug, Deserialize)]
struct LlmSeedProposal {
    function: String,
    arguments: Vec<serde_json::Value>,
}

struct LlmPlateauOutcome {
    corpus: PersistentCorpus,
    proposed_count: usize,
    invalid_count: usize,
    stderr: String,
    duration_ms: u64,
}

pub(super) fn llm_plateau_command() -> Option<String> {
    std::env::var("COURT_JESTER_LLM_PLATEAU_COMMAND")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(super) fn llm_plateau_selected_only() -> bool {
    std::env::var("COURT_JESTER_LLM_PLATEAU_SELECTED_ONLY")
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes"
            )
        })
}

async fn propose_llm_plateau_seeds(
    command: &str,
    language: &Language,
    functions: &[FunctionInfo],
    corpus: &PersistentCorpus,
    verification_plan: &VerificationPlan,
    project_dir: Option<&str>,
) -> Result<LlmPlateauOutcome, String> {
    let started = Instant::now();
    let prompt = serde_json::json!({
        "protocol_version": 1,
        "task": "Propose high-value argument lists that may reach behavior not represented in the retained corpus. Return JSON only.",
        "language": match language {
            Language::Python => "python",
            Language::TypeScript => "typescript",
        },
        "constraints": {
            "maximum_seeds": 32,
            "response_schema": {
                "seeds": [{
                    "function": "exact exported function name",
                    "arguments": ["JSON value for each positional argument"]
                }]
            }
        },
        "targets": functions.iter().map(|function| serde_json::json!({
            "function": function.name,
            "line": function.line,
            "parameters": function.params.iter().map(|parameter| serde_json::json!({
                "name": parameter.name,
                "type": parameter.type_annotation,
                "optional": parameter.optional,
                "keyword_only": parameter.keyword_only,
                "variadic": parameter.variadic.is_some(),
            })).collect::<Vec<_>>(),
            "predicates": function.predicate_seeds,
        })).collect::<Vec<_>>(),
        "context": {
            "parameter_domains": verification_plan.parameter_domains,
            "contracts": verification_plan.contracts,
        },
        "retained_corpus": corpus,
    });
    let prompt = serde_json::to_vec(&prompt)
        .map_err(|error| format!("failed to serialize LLM plateau prompt: {error}"))?;
    let mut process = tokio::process::Command::new(command);
    process
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .env("COURT_JESTER_LLM_PROTOCOL", "plateau-seeds-v1");
    if let Some(project_dir) = project_dir {
        process.current_dir(project_dir);
    }
    let mut child = process
        .spawn()
        .map_err(|error| format!("failed to launch LLM plateau command `{command}`: {error}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "LLM plateau command stdin was unavailable".to_string())?;
    stdin
        .write_all(&prompt)
        .await
        .map_err(|error| format!("failed to write LLM plateau prompt: {error}"))?;
    drop(stdin);
    let output = tokio::time::timeout(std::time::Duration::from_secs(20), child.wait_with_output())
        .await
        .map_err(|_| "LLM plateau command timed out after 20 seconds".to_string())?
        .map_err(|error| format!("LLM plateau command failed: {error}"))?;
    if output.stdout.len() > 1_048_576 || output.stderr.len() > 1_048_576 {
        return Err("LLM plateau command output exceeded 1 MiB".into());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        return Err(format!(
            "LLM plateau command exited with {}{}",
            output
                .status
                .code()
                .map(|code| code.to_string())
                .unwrap_or_else(|| "a signal".into()),
            if stderr.is_empty() {
                String::new()
            } else {
                format!(": {stderr}")
            }
        ));
    }
    let response: LlmPlateauResponse = serde_json::from_slice(&output.stdout)
        .map_err(|error| format!("LLM plateau command returned invalid JSON: {error}"))?;
    let proposed_count = response.seeds.len();
    let mut invalid_count = proposed_count.saturating_sub(32);
    let mut proposed_corpus = PersistentCorpus::new();
    for proposal in response.seeds.into_iter().take(32) {
        let Some(function) = functions
            .iter()
            .find(|function| function.name == proposal.function)
        else {
            invalid_count += 1;
            continue;
        };
        let required = function
            .params
            .iter()
            .filter(|parameter| {
                !parameter.optional
                    && parameter.default_value.is_none()
                    && parameter.variadic.is_none()
            })
            .count();
        let has_variadic = function
            .params
            .iter()
            .any(|parameter| parameter.variadic.is_some());
        let positional_limit = function
            .params
            .iter()
            .filter(|parameter| !parameter.keyword_only && parameter.variadic.is_none())
            .count();
        let has_required_keyword_only = function.params.iter().any(|parameter| {
            parameter.keyword_only && !parameter.optional && parameter.default_value.is_none()
        });
        if has_required_keyword_only
            || proposal.arguments.len() < required
            || (!has_variadic && proposal.arguments.len() > positional_limit)
            || serde_json::to_vec(&proposal.arguments)
                .map(|bytes| bytes.len() > 65_536)
                .unwrap_or(true)
        {
            invalid_count += 1;
            continue;
        }
        let surface_id = format!("{}:{}", function.name, function.line);
        let rows = proposed_corpus.entry(surface_id).or_default();
        if !rows.contains(&proposal.arguments) {
            rows.push(proposal.arguments);
        }
    }
    Ok(LlmPlateauOutcome {
        corpus: proposed_corpus,
        proposed_count,
        invalid_count,
        stderr,
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_llm_plateau_stage(
    code: &str,
    language: &Language,
    verification_context: &VerificationContext,
    functions_to_fuzz: &[FunctionInfo],
    all_classes: &[ClassInfo],
    all_aliases: &[TypeAliasInfo],
    verification_plan: &VerificationPlan,
    persistent_corpus: &PersistentCorpus,
    corpus_path: Option<&Path>,
    corpus_loaded_count: usize,
    corpus_retained_count: &mut usize,
    corpus_update: &mut PersistentCorpus,
    generated_failures: &mut Vec<VerificationFinding>,
    opts: &VerifyOptions<'_>,
    execute_timeout: f64,
    candidate_project_dir: &str,
    candidate_source_file: Option<&str>,
) -> Option<VerificationStage> {
    let command = llm_plateau_command()?;
    let plateaued = corpus_loaded_count > 0
        && *corpus_retained_count <= corpus_loaded_count
        && generated_failures.is_empty();
    if !plateaued {
        return Some(VerificationStage {
            name: "llm_plateau_escape".into(),
            status: StageStatus::Skipped,
            duration_ms: 0,
            detail: Some(serde_json::json!({
                "reason": if corpus_loaded_count == 0 {
                    "insufficient_corpus_history"
                } else if !generated_failures.is_empty() {
                    "behavioral_failure_already_found"
                } else {
                    "corpus_progressing"
                },
                "corpus_loaded": corpus_loaded_count,
                "corpus_retained": *corpus_retained_count,
            })),
            message: None,
        });
    }
    match propose_llm_plateau_seeds(
        &command,
        language,
        functions_to_fuzz,
        persistent_corpus,
        verification_plan,
        Some(candidate_project_dir),
    )
    .await
    {
        Err(error) => Some(VerificationStage {
            name: "llm_plateau_escape".into(),
            status: StageStatus::Advisory,
            duration_ms: 0,
            detail: Some(serde_json::json!({
                "reason": "proposal_command_failed",
                "error": error,
            })),
            message: Some(
                "LLM plateau escape was requested but did not produce usable seeds".into(),
            ),
        }),
        Ok(mut proposal) => {
            for (surface_id, retained_rows) in persistent_corpus {
                if let Some(rows) = proposal.corpus.get_mut(surface_id) {
                    rows.retain(|row| !retained_rows.contains(row));
                }
            }
            proposal.corpus.retain(|_, rows| !rows.is_empty());
            if proposal.corpus.is_empty() {
                return Some(VerificationStage {
                    name: "llm_plateau_escape".into(),
                    status: StageStatus::Advisory,
                    duration_ms: proposal.duration_ms,
                    detail: Some(serde_json::json!({
                        "reason": "no_novel_valid_seeds",
                        "proposed": proposal.proposed_count,
                        "invalid": proposal.invalid_count,
                        "stderr": proposal.stderr,
                    })),
                    message: Some("LLM plateau escape produced no novel valid seed".into()),
                });
            }
            let accepted_count = proposal.corpus.values().map(Vec::len).sum::<usize>();
            let selected_only = llm_plateau_selected_only();
            let mut plateau_plan = verification_plan.clone();
            let mut plateau_inputs = corpus_inputs(
                &proposal.corpus,
                functions_to_fuzz,
                language,
                candidate_source_file,
            );
            if !selected_only {
                plateau_inputs.append(&mut plateau_plan.inputs);
            }
            plateau_plan.inputs = plateau_inputs;
            let plateau_fuzz_plan = synthesize::synthesize_plan_for_verification(
                functions_to_fuzz,
                all_classes,
                all_aliases,
                language,
                &plateau_plan,
            );
            let plateau_code = generated_verifier_source(
                &verification_context.candidate,
                code,
                language,
                functions_to_fuzz,
                all_classes,
                &plateau_fuzz_plan.coverage,
                &plateau_fuzz_plan.code,
            );
            let plateau_execution = execute_generated_harness(
                &verification_context.candidate,
                plateau_code,
                HarnessKind::GeneratedVerifier,
                opts,
                language,
                execute_timeout,
                Some(candidate_project_dir),
                candidate_source_file,
            )
            .await;
            let plateau_process = plateau_execution.process;
            let plateau_findings = parse_findings(&plateau_process.stdout).unwrap_or_default();
            let plateau_corpus = parse_corpus(&plateau_process.stdout);
            for (surface_id, rows) in proposal
                .corpus
                .into_iter()
                .chain(plateau_corpus.into_iter())
            {
                let retained = corpus_update.entry(surface_id).or_default();
                for row in rows {
                    if !retained.contains(&row) {
                        retained.push(row);
                    }
                }
            }
            *corpus_retained_count = persist_corpus(corpus_path, corpus_update);
            let execution_ok = plateau_process.exit_code == Some(0)
                && !plateau_process.timed_out
                && !plateau_process.memory_error;
            let gating_finding_count = plateau_findings
                .iter()
                .filter(|finding| {
                    finding_fails_execute_gate(
                        opts.execute_gate,
                        finding,
                        opts.inferred_oracle_gate,
                    )
                })
                .count();
            let unknown_finding_count = plateau_findings
                .iter()
                .filter(|finding| finding.input_classification == InputClassification::Unknown)
                .count();
            let status = if gating_finding_count > 0 {
                StageStatus::Failed
            } else if execute_stage_ok(
                &plateau_process,
                opts.execute_gate,
                opts.inferred_oracle_gate,
                &plateau_findings,
                &[],
                false,
            ) {
                StageStatus::Passed
            } else {
                StageStatus::Inconclusive
            };
            let finding_count = plateau_findings.len();
            generated_failures.extend(plateau_findings);
            Some(VerificationStage {
                name: "llm_plateau_escape".into(),
                status,
                duration_ms: proposal.duration_ms + plateau_process.duration_ms,
                detail: Some(serde_json::json!({
                    "proposed": proposal.proposed_count,
                    "accepted": accepted_count,
                    "selected_only": selected_only,
                    "invalid": proposal.invalid_count,
                    "finding_count": finding_count,
                    "gating_finding_count": gating_finding_count,
                    "unknown_finding_count": unknown_finding_count,
                    "corpus_retained": *corpus_retained_count,
                    "stderr": proposal.stderr,
                    "execution": plateau_process,
                })),
                message: (!execution_ok && finding_count == 0)
                    .then(|| "LLM-proposed seeds could not be executed authoritatively".into()),
            })
        }
    }
}
