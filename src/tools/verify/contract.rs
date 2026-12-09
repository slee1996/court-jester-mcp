//! Reviewed-contract execution as a verification strategy, not a parallel verdict.

use super::{coverage_counts, coverage_entry_for_verify, sandbox_options, VerifyOptions};
use crate::tools::contracts::{self, ContractOptions};
use crate::types::*;
use std::time::Instant;

fn blocker(message: String, kind: FailureKind) -> FailureDiagnostic {
    FailureDiagnostic {
        domain: FailureDomain::VerifierHarness,
        kind,
        component: DiagnosticComponent::FuzzHarness,
        impact: DiagnosticImpact::Blocking,
        message,
        process: None,
        limits: None,
    }
}

fn contract_failure_diagnostic_message(failure: &serde_json::Value) -> String {
    if failure["oracle"].as_str() == Some("must_raise") {
        let path = failure["path"].as_str().unwrap_or("<unknown>");
        let args = failure
            .get("args")
            .map(serde_json::Value::to_string)
            .unwrap_or_else(|| "[]".into());
        let expected = failure["expected"].as_str().unwrap_or("expected exception");
        let reason = failure["reason"]
            .as_str()
            .unwrap_or("did not satisfy must_raise contract");
        return format!("{path} args={args} violated must_raise contract ({expected}): {reason}");
    }
    "an admitted input violated the reviewed contract; inspect the contract failure and replay command".into()
}

pub(super) async fn run_reviewed_contract(
    code: &str,
    language: &Language,
    analysis: &AnalysisResult,
    context: &VerificationContext,
    opts: &VerifyOptions<'_>,
    contract_file: &str,
    contract_options: &ContractOptions,
) -> Vec<VerificationStage> {
    let started = Instant::now();
    let source_file = context.candidate.target_source.source_file.as_deref();
    let result = match source_file {
        Some(source_file) => {
            let file = source_file.to_string_lossy();
            contracts::run_contract_source(
                &file,
                contract_file,
                language,
                &context.candidate,
                sandbox_options(
                    opts,
                    language,
                    super::execute_timeout_for(language),
                    opts.memory_mb,
                    opts.project_dir,
                    opts.source_file,
                ),
                opts.base_source_file,
                opts.base_project_dir,
                contract_options,
                code,
            )
            .await
        }
        None => Err("contract verification requires a materialized candidate source file".into()),
    };
    let mut detail = match result {
        Ok(detail) => detail,
        Err(message) => serde_json::json!({
            "verdict": "inconclusive",
            "reason": message,
            "diagnostics": [blocker(message.clone(), FailureKind::InvalidConfiguration)],
        }),
    };
    let valid_invocations = detail["completed_invocations"].as_u64().unwrap_or(0);
    let evaluated_oracles = detail["evaluated_oracles"].as_u64().unwrap_or(0);
    let status = match detail["verdict"].as_str() {
        Some("fail") if valid_invocations > 0 && detail["failure"].is_object() => {
            StageStatus::Failed
        }
        Some("pass") if evaluated_oracles > 0 => StageStatus::Passed,
        _ => StageStatus::Inconclusive,
    };
    if status == StageStatus::Failed {
        detail["diagnostics"] = serde_json::json!([FailureDiagnostic {
            domain: FailureDomain::TargetCode,
            kind: FailureKind::ContractViolation,
            component: DiagnosticComponent::FuzzHarness,
            impact: DiagnosticImpact::Gating,
            message: contract_failure_diagnostic_message(&detail["failure"]),
            process: None,
            limits: None,
        }]);
    } else if status == StageStatus::Inconclusive && !detail["diagnostics"].is_array() {
        let message = detail["reason"]
            .as_str()
            .unwrap_or("contract execution produced no conclusive behavioral evidence")
            .to_string();
        detail["diagnostics"] = serde_json::json!([blocker(message, FailureKind::ToolFailure)]);
    }
    detail["valid_invocations"] = valid_invocations.into();
    detail["evaluated_oracles"] = evaluated_oracles.into();
    detail["no_inputs_reached"] = (if valid_invocations == 0 { 1 } else { 0 }).into();
    let surfaces = detail["surfaces"].as_array().cloned().unwrap_or_default();
    let coverage = analysis.functions.iter().map(|function| {
        let checked = surfaces.iter().any(|surface| {
            surface["path"].as_str() == Some(function.name.as_str())
                && surface["defined_in_target"] == true
                && surface["firstlineno"].as_u64() == Some(function.line as u64)
                && surface["evaluated_oracles"].as_u64().unwrap_or(0) > 0
        });
        coverage_entry_for_verify(
            function,
            if checked { FuzzFunctionStatus::CheckedDirect } else { FuzzFunctionStatus::SkippedNoFuzzableSurface },
            (!checked).then(|| "no completed reviewed-contract oracle for this surface; add it to the contract or supply a receiver recipe".into()),
        )
    }).collect::<Vec<_>>();
    let coverage_gap = coverage
        .iter()
        .any(|surface| surface.required && surface.status != FuzzFunctionStatus::CheckedDirect);
    vec![
        VerificationStage {
            name: "coverage".into(),
            status: if coverage_gap { StageStatus::Inconclusive } else { StageStatus::Passed },
            duration_ms: 0,
            detail: Some(serde_json::json!({"functions": coverage, "counts": coverage_counts(&coverage), "strategy": "reviewed_contract"})),
            message: coverage_gap.then(|| "some exported surfaces have no completed reviewed-contract oracle".into()),
        },
        VerificationStage {
            name: "contract".into(),
            status,
            duration_ms: started.elapsed().as_millis() as u64,
            message: (status == StageStatus::Inconclusive).then(|| "reviewed contract could not establish behavioral evidence; inspect the recorded capability or contract reason".into()),
            detail: Some(detail),
        },
    ]
}
