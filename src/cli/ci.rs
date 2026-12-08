//! Changed-file verification and CI report rendering.

use super::args::{read_file, require_base, resolve_complexity_threshold, CandidateState, CliArgs};
use court_jester::tools;
use court_jester::types::{
    DiagnosticImpact, FailureDomain, Language, ReportLevel, SourceMode, StageStatus,
    ToolProvenance, VerificationReport, VerificationVerdict, DEFAULT_PYTHON_DOCKER_IMAGE,
    DEFAULT_TYPESCRIPT_DOCKER_IMAGE,
};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const CI_ALL_GATES: [&str; 7] = [
    "parse",
    "complexity",
    "lint",
    "coverage",
    "portability",
    "execute",
    "test",
];
const CI_DEFAULT_GATES: [&str; 6] = [
    "parse",
    "lint",
    "coverage",
    "portability",
    "execute",
    "test",
];

#[derive(Debug)]
struct CiPreparedFile {
    pub(super) relative_path: String,
    pub(super) language: Language,
    pub(super) absolute_string: String,
    pub(super) code: String,
    pub(super) diff: Option<String>,
    pub(super) candidate_count: usize,
    test_entrypoint: Option<CiTestEntrypoint>,
}

#[derive(Debug, Clone)]
struct CiSelectedCandidate {
    relative_path: String,
    language: Language,
    untracked: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub(super) struct CiSelectionAccounting {
    pub(super) discovered_changed_paths: usize,
    pub(super) committed_diff_files: Vec<String>,
    pub(super) tracked_worktree_files: Vec<String>,
    pub(super) untracked_eligible_files: Vec<String>,
    pub(super) eligible_files: Vec<String>,
    pub(super) unsupported_changed_files: Vec<String>,
    pub(super) excluded_files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) no_work_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) no_work_guidance: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct CiFileResult {
    pub(super) file: String,
    pub(super) language: Language,
    pub(super) verdict: VerificationVerdict,
    pub(super) failing_gates: Vec<String>,
    pub(super) report: VerificationReport,
}

#[derive(Debug, Clone)]
pub(super) struct CiTestEntrypoint {
    pub(super) source_file: String,
    pub(super) code: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct CiTestEntrypoints {
    pub(super) python: Option<CiTestEntrypoint>,
    pub(super) typescript: Option<CiTestEntrypoint>,
}

impl CiTestEntrypoints {
    fn for_language(&self, language: Language) -> Option<&CiTestEntrypoint> {
        match language {
            Language::Python => self.python.as_ref(),
            Language::TypeScript => self.typescript.as_ref(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct CiTestQualitySummary {
    pub(super) max_mutants: usize,
    #[serde(flatten)]
    pub(super) counts: tools::verify::TestQualitySummary,
}

pub(super) fn ci_test_quality_summary(
    max_mutants: usize,
    summaries: impl IntoIterator<Item = tools::verify::TestQualitySummary>,
) -> CiTestQualitySummary {
    let mut counts = tools::verify::TestQualitySummary::default();
    for summary in summaries {
        counts.add(summary);
    }
    CiTestQualitySummary {
        max_mutants,
        counts,
    }
}

#[derive(Debug, Clone)]
pub(super) struct CiRunResult {
    pub(super) base: String,
    pub(super) head: String,
    pub(super) base_commit: String,
    pub(super) head_commit: String,
    pub(super) candidate_state: super::args::CandidateState,
    pub(super) candidate_workspace: Option<String>,
    pub(super) gates: Vec<String>,
    pub(super) changed_files: usize,
    pub(super) checked_files: usize,
    pub(super) skipped_files: Vec<String>,
    pub(super) selection: CiSelectionAccounting,
    pub(super) files: Vec<CiFileResult>,
    pub(super) test_quality: Option<CiTestQualitySummary>,
    pub(super) verdict: VerificationVerdict,
}

#[derive(Debug, Clone, serde::Serialize)]
struct CiJsonFileResult {
    pub(super) file: String,
    pub(super) language: String,
    pub(super) verdict: VerificationVerdict,
    pub(super) failing_gates: Vec<String>,
    pub(super) report: serde_json::Value,
}

pub(super) fn parse_ci_gates(raw: Option<&str>) -> Result<Vec<String>, String> {
    let requested: Vec<&str> = match raw {
        Some("all") => CI_ALL_GATES.to_vec(),
        Some(value) => value
            .split(',')
            .map(str::trim)
            .filter(|gate| !gate.is_empty())
            .collect(),
        None => CI_DEFAULT_GATES.to_vec(),
    };
    if requested.is_empty() {
        return Err("--gate requires at least one stage name".into());
    }
    let allowed: BTreeSet<&str> = CI_ALL_GATES.iter().copied().collect();
    let mut gates = BTreeSet::new();
    for gate in requested {
        if !allowed.contains(gate) {
            return Err(format!(
                "unsupported ci gate '{}'; expected one of: {}",
                gate,
                CI_ALL_GATES.join(", ")
            ));
        }
        gates.insert(gate.to_string());
    }
    Ok(gates.into_iter().collect())
}

fn stage_verdict(status: &StageStatus) -> VerificationVerdict {
    match status {
        StageStatus::Failed => VerificationVerdict::Fail,
        StageStatus::Inconclusive | StageStatus::Skipped => VerificationVerdict::Inconclusive,
        StageStatus::Passed | StageStatus::Advisory => VerificationVerdict::Pass,
    }
}

fn aggregate_verdict(
    current: VerificationVerdict,
    next: VerificationVerdict,
) -> VerificationVerdict {
    match (current, next) {
        (VerificationVerdict::Fail, _) | (_, VerificationVerdict::Fail) => {
            VerificationVerdict::Fail
        }
        (VerificationVerdict::Inconclusive, _) | (_, VerificationVerdict::Inconclusive) => {
            VerificationVerdict::Inconclusive
        }
        _ => VerificationVerdict::Pass,
    }
}

fn ci_stage_verdict(stage: &court_jester::types::VerificationStage) -> VerificationVerdict {
    let diagnostics = tools::verify::stage_diagnostics(stage);
    if diagnostics.iter().any(|diagnostic| {
        diagnostic.domain == FailureDomain::TargetCode
            && diagnostic.impact == DiagnosticImpact::Gating
    }) {
        VerificationVerdict::Fail
    } else if diagnostics
        .iter()
        .any(|diagnostic| diagnostic.impact == DiagnosticImpact::Blocking)
    {
        VerificationVerdict::Inconclusive
    } else {
        stage_verdict(&stage.status)
    }
}

fn ci_selected_verdict(report: &VerificationReport, gates: &[String]) -> VerificationVerdict {
    let selected: BTreeSet<&str> = gates.iter().map(String::as_str).collect();
    let mut verdict = VerificationVerdict::Pass;
    let mut found = false;
    for stage in &report.stages {
        if selected.contains(stage.name.as_str()) {
            found = true;
            verdict = aggregate_verdict(verdict, ci_stage_verdict(stage));
        }
    }
    if found {
        verdict
    } else {
        VerificationVerdict::Inconclusive
    }
}

fn ci_stage_failures(report: &VerificationReport, gates: &[String]) -> Vec<String> {
    let selected: BTreeSet<&str> = gates.iter().map(String::as_str).collect();
    report
        .stages
        .iter()
        .filter(|stage| {
            selected.contains(stage.name.as_str())
                && ci_stage_verdict(stage) != VerificationVerdict::Pass
        })
        .map(|stage| stage.name.clone())
        .collect()
}

fn ci_path_is_excluded(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".d.ts")
}

fn ci_language_for_path(path: &str) -> Option<Language> {
    if ci_path_is_excluded(path) {
        return None;
    }
    match Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("py") => Some(Language::Python),
        Some("ts" | "tsx" | "jsx" | "mts" | "cts" | "js" | "mjs" | "cjs") => {
            Some(Language::TypeScript)
        }
        _ => None,
    }
}

fn ci_language_name(language: &Language) -> &'static str {
    match language {
        Language::Python => "python",
        Language::TypeScript => "typescript",
    }
}

fn ci_test_language(path: &str) -> Result<Language, String> {
    match Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("py") => Ok(Language::Python),
        Some("ts" | "tsx" | "jsx" | "mts" | "cts" | "js" | "mjs" | "cjs") => {
            Ok(Language::TypeScript)
        }
        _ => Err(format!(
            "CI --test-file must end in .py or a supported TypeScript/JavaScript extension, got '{}'",
            path
        )),
    }
}

pub(super) fn ci_test_entrypoints(
    repo_dir: &Path,
    paths: &[String],
) -> Result<CiTestEntrypoints, String> {
    let mut python_path: Option<&str> = None;
    let mut typescript_path: Option<&str> = None;
    for path in paths {
        let (language, slot) = match ci_test_language(path)? {
            Language::Python => (Language::Python, &mut python_path),
            Language::TypeScript => (Language::TypeScript, &mut typescript_path),
        };
        if let Some(existing) = *slot {
            return Err(format!(
                "`ci --test-quality` accepts at most one {} --test-file; got '{}' and '{}'",
                ci_language_name(&language),
                existing,
                path
            ));
        }
        *slot = Some(path);
    }

    let load = |path: &str| -> Result<CiTestEntrypoint, String> {
        let source_path = {
            let path = Path::new(path);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                repo_dir.join(path)
            }
        };
        let source_file = source_path.to_string_lossy().into_owned();
        Ok(CiTestEntrypoint {
            code: read_file(&source_file)?,
            source_file,
        })
    };
    Ok(CiTestEntrypoints {
        python: python_path.map(load).transpose()?,
        typescript: typescript_path.map(load).transpose()?,
    })
}

fn ci_source_mode(path: &str, language: Language) -> SourceMode {
    if language == Language::Python {
        return SourceMode::Python;
    }
    match Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("tsx") | Some("jsx") => SourceMode::Tsx,
        _ => SourceMode::TypeScript,
    }
}

pub(super) fn ci_quality_allocations(max_mutants: usize, candidate_counts: &[usize]) -> Vec<usize> {
    let mut allocations = vec![0; candidate_counts.len()];
    let mut remaining = max_mutants;
    while remaining > 0 {
        let mut allocated = false;
        for (index, capacity) in candidate_counts.iter().copied().enumerate() {
            if allocations[index] >= capacity {
                continue;
            }
            allocations[index] += 1;
            remaining -= 1;
            allocated = true;
            if remaining == 0 {
                break;
            }
        }
        if !allocated {
            break;
        }
    }
    allocations
}

fn git_output(repo_dir: &Path, args: &[String]) -> Result<String, String> {
    let output = Command::new("git")
        .arg("--no-replace-objects")
        .args(args)
        .current_dir(repo_dir)
        .output()
        .map_err(|e| format!("failed to run git {}: {}", args.join(" "), e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(format!(
            "git {} failed{}",
            args.join(" "),
            if stderr.is_empty() {
                String::new()
            } else {
                format!(": {}", stderr)
            }
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn git_nul_paths(repo_dir: &Path, args: &[String]) -> Result<Vec<String>, String> {
    let output = git_output(repo_dir, args)?;
    let mut paths = output
        .split('\0')
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

fn git_merge_base(repo_dir: &Path, base: &str, head: &str) -> String {
    git_output(
        repo_dir,
        &["merge-base".into(), base.to_string(), head.to_string()],
    )
    .ok()
    .map(|value| value.trim().to_string())
    .filter(|value| !value.is_empty())
    .unwrap_or_else(|| base.to_string())
}

fn ci_discover_candidates(
    repo_dir: &Path,
    base_commit: &str,
    head_commit: &str,
    candidate_state: CandidateState,
) -> Result<(Vec<CiSelectedCandidate>, CiSelectionAccounting, String), String> {
    let merge_base = git_merge_base(repo_dir, base_commit, head_commit);
    let range = format!("{base_commit}...{head_commit}");
    let committed_diff_files = git_nul_paths(
        repo_dir,
        &[
            "diff".into(),
            "--name-only".into(),
            "-z".into(),
            "--diff-filter=ACMRTUXB".into(),
            range.clone(),
        ],
    )?;
    let committed_deleted = git_nul_paths(
        repo_dir,
        &[
            "diff".into(),
            "--name-only".into(),
            "-z".into(),
            "--diff-filter=D".into(),
            range,
        ],
    )?;

    let mut eligible = Vec::<CiSelectedCandidate>::new();
    let mut eligible_set = BTreeSet::<String>::new();
    let mut unsupported_set = BTreeSet::<String>::new();
    let mut excluded_set = BTreeSet::<String>::new();
    let mut tracked_worktree_files = Vec::<String>::new();
    let mut untracked_eligible_files = Vec::<String>::new();

    match candidate_state {
        CandidateState::Committed => {
            for path in &committed_diff_files {
                if ci_path_is_excluded(path) {
                    excluded_set.insert(path.clone());
                } else if let Some(language) = ci_language_for_path(path) {
                    if eligible_set.insert(path.clone()) {
                        eligible.push(CiSelectedCandidate {
                            relative_path: path.clone(),
                            language,
                            untracked: false,
                        });
                    }
                } else {
                    unsupported_set.insert(path.clone());
                }
            }
            for path in &committed_deleted {
                if !eligible_set.contains(path) && !unsupported_set.contains(path) {
                    excluded_set.insert(path.clone());
                }
            }
        }
        CandidateState::WorkingTree => {
            let current_head = super::revisions::resolve_revision(repo_dir, "HEAD")?;
            tracked_worktree_files = git_nul_paths(
                repo_dir,
                &[
                    "diff".into(),
                    "--name-only".into(),
                    "-z".into(),
                    "--diff-filter=ACMRTUXB".into(),
                    "HEAD".into(),
                ],
            )?;
            let worktree_vs_base = git_nul_paths(
                repo_dir,
                &[
                    "diff".into(),
                    "--name-only".into(),
                    "-z".into(),
                    "--diff-filter=ACMRTUXB".into(),
                    merge_base.clone(),
                ],
            )?;
            let deleted_vs_base = git_nul_paths(
                repo_dir,
                &[
                    "diff".into(),
                    "--name-only".into(),
                    "-z".into(),
                    "--diff-filter=D".into(),
                    merge_base.clone(),
                ],
            )?;
            let deleted_vs_head = git_nul_paths(
                repo_dir,
                &[
                    "diff".into(),
                    "--name-only".into(),
                    "-z".into(),
                    "--diff-filter=D".into(),
                    "HEAD".into(),
                ],
            )?;
            let untracked_all = git_nul_paths(
                repo_dir,
                &[
                    "ls-files".into(),
                    "--others".into(),
                    "--exclude-standard".into(),
                    "-z".into(),
                ],
            )?;

            let mut tracked_candidates = BTreeSet::<String>::new();
            for path in &worktree_vs_base {
                tracked_candidates.insert(path.clone());
            }
            if head_commit != current_head {
                let deleted_head_set: BTreeSet<&str> =
                    deleted_vs_head.iter().map(String::as_str).collect();
                for path in &committed_diff_files {
                    if !deleted_head_set.contains(path.as_str()) {
                        tracked_candidates.insert(path.clone());
                    }
                }
            }

            for path in &tracked_candidates {
                if ci_path_is_excluded(path) {
                    excluded_set.insert(path.clone());
                } else if let Some(language) = ci_language_for_path(path) {
                    if eligible_set.insert(path.clone()) {
                        eligible.push(CiSelectedCandidate {
                            relative_path: path.clone(),
                            language,
                            untracked: false,
                        });
                    }
                } else {
                    unsupported_set.insert(path.clone());
                }
            }

            for path in &untracked_all {
                if tracked_candidates.contains(path) {
                    continue;
                }
                if ci_path_is_excluded(path) {
                    excluded_set.insert(path.clone());
                } else if let Some(language) = ci_language_for_path(path) {
                    untracked_eligible_files.push(path.clone());
                    if eligible_set.insert(path.clone()) {
                        eligible.push(CiSelectedCandidate {
                            relative_path: path.clone(),
                            language,
                            untracked: true,
                        });
                    }
                } else {
                    unsupported_set.insert(path.clone());
                }
            }

            for path in deleted_vs_base.iter().chain(deleted_vs_head.iter()) {
                if !eligible_set.contains(path) && !unsupported_set.contains(path) {
                    excluded_set.insert(path.clone());
                }
            }
        }
    }

    eligible.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    untracked_eligible_files.sort();
    untracked_eligible_files.dedup();

    let eligible_files: Vec<String> = eligible_set.into_iter().collect();
    let unsupported_changed_files: Vec<String> = unsupported_set.into_iter().collect();
    let excluded_files: Vec<String> = excluded_set.into_iter().collect();
    let discovered_changed_paths =
        eligible_files.len() + unsupported_changed_files.len() + excluded_files.len();

    let accounting = CiSelectionAccounting {
        discovered_changed_paths,
        committed_diff_files,
        tracked_worktree_files,
        untracked_eligible_files,
        eligible_files,
        unsupported_changed_files,
        excluded_files,
        no_work_reason: None,
        no_work_guidance: None,
    };
    Ok((eligible, accounting, merge_base))
}

fn ci_file_unified_diff(
    repo_dir: &Path,
    candidate_state: CandidateState,
    base_commit: &str,
    head_commit: &str,
    merge_base: &str,
    relative_path: &str,
    untracked: bool,
) -> Result<Option<String>, String> {
    if untracked {
        return Ok(None);
    }
    let output = match candidate_state {
        CandidateState::Committed => git_output(
            repo_dir,
            &[
                "diff".into(),
                "--unified=0".into(),
                format!("{base_commit}...{head_commit}"),
                "--".into(),
                relative_path.to_string(),
            ],
        )?,
        CandidateState::WorkingTree => git_output(
            repo_dir,
            &[
                "diff".into(),
                "--unified=0".into(),
                merge_base.to_string(),
                "--".into(),
                relative_path.to_string(),
            ],
        )?,
    };
    Ok((!output.is_empty()).then_some(output))
}

fn archive_baseline_tree(repo_dir: &Path, revision: &str) -> Result<TempDir, String> {
    super::revisions::materialize(repo_dir, revision)
}

pub(super) async fn run_ci_for_repo(
    repo_dir: &Path,
    args: &CliArgs,
) -> Result<CiRunResult, String> {
    if args.file.is_some() || args.language.is_some() {
        return Err("`court-jester ci` does not accept --file or --language".into());
    }
    if args.tests_only {
        return Err("`court-jester ci` does not support --tests-only".into());
    }
    if args.test_quality_max_mutants.is_some()
        && args.test_files.is_empty()
        && args.config_targets.is_empty()
    {
        return Err(
            "`court-jester ci --test-quality` requires an authoritative --test-file".into(),
        );
    }
    let base = require_base(args)?.to_string();
    let head = args.head.clone().unwrap_or_else(|| "HEAD".into());
    let invocation_dir = repo_dir;
    let root = super::candidate::repo_root(repo_dir)?;
    let repo_dir = root.as_path();
    let candidate_root = args
        .candidate_root
        .as_deref()
        .map(Path::new)
        .unwrap_or(repo_dir);
    let base_commit = super::revisions::resolve_revision(repo_dir, &base)?;
    let head_commit = super::revisions::resolve_revision(repo_dir, &head)?;
    let suppressions = super::args::read_suppressions(args.suppressions_file.as_deref())?;
    let test_entrypoints = ci_test_entrypoints(invocation_dir, &args.test_files)?;
    let baseline_temp = archive_baseline_tree(repo_dir, &base_commit)?;
    let gates = parse_ci_gates(args.gate.as_deref())?;
    let (changed_files, mut selection, merge_base) =
        ci_discover_candidates(repo_dir, &base_commit, &head_commit, args.candidate_state)?;
    if args.harness_args_explicit && changed_files.len() != 1 {
        return Err(
            "`ci` accepts --harness-args-json only when exactly one changed target is selected"
                .into(),
        );
    }
    let complexity_threshold = resolve_complexity_threshold(args)?;
    let mut prepared_files = Vec::new();
    let mut skipped_files = Vec::new();
    for candidate in &changed_files {
        let relative_path = &candidate.relative_path;
        let language = candidate.language;
        let absolute = candidate_root.join(relative_path);
        if !absolute.is_file() {
            skipped_files.push(relative_path.clone());
            continue;
        }
        let absolute_string = absolute.to_string_lossy().into_owned();
        let code = read_file(&absolute_string)?;
        let file_diff = ci_file_unified_diff(
            repo_dir,
            args.candidate_state,
            &base_commit,
            &head_commit,
            &merge_base,
            relative_path,
            candidate.untracked,
        )?;
        let test_entrypoint =
            if let Some(tests) = super::config::mapped_tests(&args.config_targets, &absolute)? {
                let mapped = ci_test_entrypoints(repo_dir, tests)?;
                Some(
                    mapped.for_language(language).cloned().ok_or(
                        "configured source mapping has no test entrypoint for its language",
                    )?,
                )
            } else {
                test_entrypoints.for_language(language).cloned()
            };
        let candidate_count =
            if args.test_quality_max_mutants.is_some() && test_entrypoint.is_some() {
                tools::verify::test_quality_candidate_count(
                    &code,
                    &language,
                    ci_source_mode(relative_path, language),
                    Some(absolute_string.as_str()),
                    file_diff.as_deref(),
                )
                // Allocation is advisory; the per-file stage owns and reports planning errors.
                .unwrap_or(0)
            } else {
                0
            };
        prepared_files.push(CiPreparedFile {
            relative_path: relative_path.clone(),
            language,
            absolute_string,
            code,
            diff: file_diff,
            candidate_count,
            test_entrypoint,
        });
    }
    let quality_allocations = args
        .test_quality_max_mutants
        .map(|max_mutants| {
            ci_quality_allocations(
                max_mutants,
                &prepared_files
                    .iter()
                    .map(|file| file.candidate_count)
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap_or_else(|| vec![0; prepared_files.len()]);

    let project_dir = args
        .project_dir
        .clone()
        .or_else(|| Some(candidate_root.to_string_lossy().into_owned()));
    let mut files = Vec::new();
    let mut verdict = VerificationVerdict::Pass;
    for (file_index, prepared) in prepared_files.into_iter().enumerate() {
        let baseline_path = baseline_temp.path().join(&prepared.relative_path);
        let baseline_code = baseline_path
            .is_file()
            .then(|| read_file(&baseline_path.to_string_lossy()))
            .transpose()?;
        let has_baseline = baseline_code.is_some();
        let test_entrypoint = prepared.test_entrypoint.as_ref();
        let test_quality_max_mutants = args.test_quality_max_mutants.map(|_| {
            test_entrypoint
                .map(|_| quality_allocations[file_index])
                .unwrap_or(0)
        });
        let report = tools::verify::verify(
            &prepared.code,
            &prepared.language,
            tools::verify::VerifyOptions {
                test_code: test_entrypoint.map(|entrypoint| entrypoint.code.as_str()),
                test_source_file: test_entrypoint.map(|entrypoint| entrypoint.source_file.as_str()),
                test_runner: args.test_runner,
                test_quality_max_mutants,
                complexity_threshold,
                complexity_metric: args.complexity_metric,
                project_dir: project_dir.as_deref(),
                lint_config_path: args.config_path.as_deref(),
                lint_virtual_file_path: None,
                diff: prepared.diff.as_deref(),
                suppressions: suppressions.as_deref(),
                suppression_source: args.suppressions_file.as_deref(),
                auto_seed: !args.no_auto_seed,
                base_code: baseline_code.as_deref(),
                base_source_file: has_baseline.then(|| baseline_path.to_str()).flatten(),
                base_project_dir: has_baseline
                    .then(|| baseline_temp.path().to_str())
                    .flatten(),
                source_file: Some(prepared.absolute_string.as_str()),
                output_dir: args.output_dir.as_deref(),
                report_level: args.report_level,
                execute_gate: args.execute_gate,
                coverage_gate: args.coverage_gate,
                inferred_oracle_gate: args.inferred_oracle_gate,
                runtime_profile: args.runtime_profile,
                memory_mb: args.verification_memory_mb(),
                network: args.network,
                harness_args: args.harness_args.clone(),
                python_docker_image: args
                    .python_docker_image
                    .as_deref()
                    .unwrap_or(DEFAULT_PYTHON_DOCKER_IMAGE),
                typescript_docker_image: args
                    .typescript_docker_image
                    .as_deref()
                    .unwrap_or(DEFAULT_TYPESCRIPT_DOCKER_IMAGE),
                tests_only: false,
            },
        )
        .await;
        let failing_gates = ci_stage_failures(&report, &gates);
        let file_verdict = ci_selected_verdict(&report, &gates);
        verdict = aggregate_verdict(verdict, file_verdict);
        files.push(CiFileResult {
            file: prepared.relative_path,
            language: prepared.language,
            verdict: file_verdict,
            failing_gates,
            report,
        });
    }

    if !skipped_files.is_empty() {
        verdict = aggregate_verdict(verdict, VerificationVerdict::Inconclusive);
    }
    if files.is_empty() {
        verdict = VerificationVerdict::Inconclusive;
        if !skipped_files.is_empty() {
            selection.no_work_reason = Some("all_selected_files_skipped".into());
            selection.no_work_guidance = Some(format!(
                "All {} selected eligible file(s) were unavailable on disk and skipped; zero files were verified.",
                skipped_files.len()
            ));
        } else if selection.discovered_changed_paths > 0 {
            selection.no_work_reason = Some("no_eligible_source_files".into());
            selection.no_work_guidance = Some(format!(
                "Detected {} changed path(s) ({} unsupported, {} excluded) with zero eligible Python/TypeScript source files; no behavioral verification occurred.",
                selection.discovered_changed_paths,
                selection.unsupported_changed_files.len(),
                selection.excluded_files.len()
            ));
        } else {
            selection.no_work_reason = Some("no_changed_files".into());
            selection.no_work_guidance = Some(
                "No committed or working-tree changes were detected against the selected base revision; zero files were verified."
                    .into(),
            );
        }
    }
    let test_quality = args.test_quality_max_mutants.map(|max_mutants| {
        ci_test_quality_summary(
            max_mutants,
            files
                .iter()
                .filter_map(|file| tools::verify::test_quality_summary(&file.report)),
        )
    });
    Ok(CiRunResult {
        base,
        head,
        base_commit,
        head_commit,
        candidate_state: args.candidate_state,
        candidate_workspace: args.candidate_root.clone(),
        gates,
        changed_files: changed_files.len(),
        checked_files: files.len(),
        skipped_files,
        selection,
        files,
        test_quality,
        verdict,
    })
}

fn ci_stage_brief(stage: &court_jester::types::VerificationStage) -> String {
    match stage.name.as_str() {
        "complexity" => {
            let count = stage
                .detail
                .as_ref()
                .and_then(|detail| detail.get("violations"))
                .and_then(|value| value.as_array())
                .map(|value| value.len())
                .unwrap_or(0);
            format!("{count} violation(s)")
        }
        "execute" => {
            let findings = stage
                .detail
                .as_ref()
                .and_then(|detail| detail.get("findings"))
                .and_then(|value| value.as_array());
            let count_severity = |wanted: &str| {
                findings
                    .map(|items| {
                        items
                            .iter()
                            .filter(|finding| {
                                finding.get("severity").and_then(|value| value.as_str())
                                    == Some(wanted)
                            })
                            .count()
                    })
                    .unwrap_or(0)
            };
            format!(
                "{} crash(es), {} property violation(s)",
                count_severity("crash"),
                count_severity("property_violation")
            )
        }
        "test" | "parse" | "portability" | "lint" | "coverage" => stage
            .message
            .clone()
            .unwrap_or_else(|| "stage did not complete".into()),
        _ => stage
            .message
            .clone()
            .unwrap_or_else(|| "stage did not complete".into()),
    }
}

pub(super) fn verdict_label(verdict: &VerificationVerdict) -> &'static str {
    match verdict {
        VerificationVerdict::Pass => "PASS",
        VerificationVerdict::Fail => "FAIL",
        VerificationVerdict::Inconclusive => "INCONCLUSIVE",
    }
}

fn ci_test_quality_brief(summary: &CiTestQualitySummary) -> String {
    format!(
        "planned={}, killed={}, survived={}, unjudged={}, coupling={}",
        summary.counts.planned,
        summary.counts.killed,
        summary.counts.survived,
        summary.counts.unjudged,
        summary.counts.coupling
    )
}

pub(super) fn render_ci_human(result: &CiRunResult) -> String {
    let mut out = String::new();
    out.push_str(&format!("CI: {}\n", verdict_label(&result.verdict)));
    out.push_str(&format!("Range: {}...{}\n", result.base, result.head));
    out.push_str(&format!("Candidate state: {:?}\n", result.candidate_state));
    if let Some(workspace) = &result.candidate_workspace {
        out.push_str(&format!("Retained candidate workspace: {workspace}\n"));
    }
    out.push_str(&format!(
        "Files: {} changed, {} checked, {} skipped\n",
        result.changed_files,
        result.checked_files,
        result.skipped_files.len()
    ));
    if result.selection.discovered_changed_paths > 0
        || !result.selection.tracked_worktree_files.is_empty()
        || !result.selection.untracked_eligible_files.is_empty()
        || !result.selection.unsupported_changed_files.is_empty()
        || !result.selection.excluded_files.is_empty()
    {
        out.push_str(&format!(
            "Selection: committed={}, worktree={}, untracked_eligible={}, unsupported={}, excluded={}\n",
            result.selection.committed_diff_files.len(),
            result.selection.tracked_worktree_files.len(),
            result.selection.untracked_eligible_files.len(),
            result.selection.unsupported_changed_files.len(),
            result.selection.excluded_files.len(),
        ));
    }
    out.push_str(&format!("Gates: {}\n", result.gates.join(", ")));
    if !result.skipped_files.is_empty() {
        out.push_str(&format!("Skipped: {}\n", result.skipped_files.join(", ")));
    }
    if let Some(reason) = &result.selection.no_work_reason {
        out.push_str(&format!("No-work reason: {reason}\n"));
    }
    if let Some(guidance) = &result.selection.no_work_guidance {
        out.push_str(&format!("Guidance: {guidance}\n"));
    }
    if let Some(summary) = &result.test_quality {
        out.push_str(&format!(
            "Test quality: {}\n",
            ci_test_quality_brief(summary)
        ));
    }
    if result
        .files
        .iter()
        .all(|file| matches!(file.verdict, VerificationVerdict::Pass))
    {
        return out;
    }
    out.push_str("\nFailing Files:\n");
    for file in result
        .files
        .iter()
        .filter(|file| !matches!(file.verdict, VerificationVerdict::Pass))
    {
        out.push_str(&format!(
            "- {} [{}]\n",
            file.file,
            file.failing_gates.join(", ")
        ));
        for gate in &file.failing_gates {
            if let Some(stage) = file.report.stages.iter().find(|stage| stage.name == *gate) {
                out.push_str(&format!("  {}: {}\n", gate, ci_stage_brief(stage)));
                for diagnostic in tools::verify::stage_diagnostics(stage) {
                    out.push_str(&format!(
                        "    - [{:?}/{:?}, {:?}] {}\n",
                        diagnostic.domain, diagnostic.kind, diagnostic.impact, diagnostic.message
                    ));
                }
            }
        }
    }
    out
}

fn github_escape(message: &str) -> String {
    message
        .replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}
pub(super) fn render_ci_github(result: &CiRunResult) -> String {
    let mut lines = Vec::new();
    for file in result
        .files
        .iter()
        .filter(|file| !matches!(file.verdict, VerificationVerdict::Pass))
    {
        for gate in &file.failing_gates {
            let Some(stage) = file.report.stages.iter().find(|stage| stage.name == *gate) else {
                continue;
            };
            let diagnostics = tools::verify::stage_diagnostics(stage);
            let confirmed_target_failure = diagnostics.iter().any(|diagnostic| {
                diagnostic.domain == FailureDomain::TargetCode
                    && diagnostic.impact == DiagnosticImpact::Gating
            });
            let blocking_non_target: Vec<_> = diagnostics
                .iter()
                .filter(|diagnostic| {
                    diagnostic.impact == DiagnosticImpact::Blocking
                        && !(diagnostic.domain == FailureDomain::TargetCode
                            && diagnostic.impact == DiagnosticImpact::Gating)
                })
                .collect();
            for diagnostic in &blocking_non_target {
                lines.push(format!(
                    "::warning file={}::{}",
                    file.file,
                    github_escape(&format!(
                        "{:?}/{:?}: {}",
                        diagnostic.domain, diagnostic.kind, diagnostic.message
                    ))
                ));
            }
            if !confirmed_target_failure && !blocking_non_target.is_empty() {
                continue;
            }
            if !confirmed_target_failure && diagnostics.is_empty() {
                lines.push(format!(
                    "::warning file={}::{}",
                    file.file,
                    github_escape(&ci_stage_brief(stage))
                ));
                continue;
            }
            match gate.as_str() {
                "complexity" => {
                    let violations = stage
                        .detail
                        .as_ref()
                        .and_then(|detail| detail.get("violations"))
                        .and_then(|value| value.as_array())
                        .cloned()
                        .unwrap_or_default();
                    for violation in violations {
                        let function = violation
                            .get("function")
                            .and_then(|value| value.as_str())
                            .unwrap_or("unknown");
                        let line = violation
                            .get("line")
                            .and_then(|value| value.as_u64())
                            .unwrap_or(1);
                        let complexity = violation
                            .get("complexity")
                            .and_then(|value| value.as_u64())
                            .unwrap_or(0);
                        let threshold = violation
                            .get("threshold")
                            .and_then(|value| value.as_u64())
                            .unwrap_or(0);
                        lines.push(format!(
                            "::error file={},line={}::{}",
                            file.file,
                            line,
                            github_escape(&format!(
                                "{} exceeded complexity threshold {} with {}",
                                function, threshold, complexity
                            ))
                        ));
                    }
                }
                "execute" => {
                    let findings = stage
                        .detail
                        .as_ref()
                        .and_then(|detail| detail.get("findings"))
                        .and_then(|value| value.as_array())
                        .cloned()
                        .unwrap_or_default();
                    if findings.is_empty() {
                        lines.push(format!(
                            "::error file={}::{}",
                            file.file,
                            github_escape(&ci_stage_brief(stage))
                        ));
                    }
                    for finding in findings {
                        let function = finding
                            .pointer("/location/function")
                            .and_then(|value| value.as_str())
                            .or_else(|| finding.get("function").and_then(|value| value.as_str()))
                            .unwrap_or("unknown");
                        let message = finding
                            .get("message")
                            .and_then(|value| value.as_str())
                            .unwrap_or("execution finding");
                        lines.push(format!(
                            "::error file={}::{}",
                            file.file,
                            github_escape(&format!("{}: {}", function, message))
                        ));
                    }
                }
                "portability" => {
                    let reason = stage
                        .detail
                        .as_ref()
                        .and_then(|detail| detail.get("reason"))
                        .and_then(|value| value.as_str())
                        .unwrap_or("Node portability failed");
                    let imports = stage
                        .detail
                        .as_ref()
                        .and_then(|detail| detail.get("failing_imports"))
                        .and_then(|value| value.as_array())
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default();
                    let suffix = if imports.is_empty() {
                        String::new()
                    } else {
                        format!(" ({imports})")
                    };
                    lines.push(format!(
                        "::error file={}::{}",
                        file.file,
                        github_escape(&format!("{reason}{suffix}"))
                    ));
                }
                _ => {
                    lines.push(format!(
                        "::error file={}::{}",
                        file.file,
                        github_escape(&ci_stage_brief(stage))
                    ));
                }
            }
        }
    }
    if let Some(reason) = &result.selection.no_work_reason {
        let guidance = result
            .selection
            .no_work_guidance
            .as_deref()
            .unwrap_or("Zero eligible files were verified.");
        lines.push(format!(
            "::warning ::{}",
            github_escape(&format!("{reason}: {guidance}"))
        ));
    }
    if let Some(summary) = &result.test_quality {
        lines.push(format!(
            "court-jester test quality: {}",
            ci_test_quality_brief(summary)
        ));
    }
    lines.push(format!(
        "court-jester ci: {} ({} checked file(s), gates: {})",
        verdict_label(&result.verdict),
        result.checked_files,
        result.gates.join(", ")
    ));
    lines.join("\n")
}

pub(super) fn ci_json_value(result: &CiRunResult, report_level: ReportLevel) -> serde_json::Value {
    let mut value = serde_json::json!({
        "tool": ToolProvenance::current(),
        "base": result.base,
        "head": result.head,
        "base_commit": result.base_commit,
        "head_commit": result.head_commit,
        "candidate_state": result.candidate_state,
        "candidate_workspace": result.candidate_workspace,
        "gates": result.gates,
        "verdict": result.verdict,
        "discovered_changed_paths": result.selection.discovered_changed_paths,
        "changed_files": result.changed_files,
        "checked_files": result.checked_files,
        "skipped_files": result.skipped_files,
        "unsupported_changed_files": result.selection.unsupported_changed_files,
        "excluded_files": result.selection.excluded_files,
        "selection": result.selection,
        "files": result.files.iter().map(|file| CiJsonFileResult {
            file: file.file.clone(),
            language: ci_language_name(&file.language).to_string(),
            verdict: file.verdict,
            failing_gates: file.failing_gates.clone(),
            report: tools::verify::report_json_value(&file.report, report_level),
        }).collect::<Vec<_>>(),
    });
    if let Some(reason) = &result.selection.no_work_reason {
        value["no_work_reason"] = serde_json::Value::String(reason.clone());
    }
    if let Some(guidance) = &result.selection.no_work_guidance {
        value["no_work_guidance"] = serde_json::Value::String(guidance.clone());
    }
    if let Some(summary) = &result.test_quality {
        value["test_quality"] =
            serde_json::to_value(summary).expect("test-quality summary serialization cannot fail");
    }
    value
}

#[cfg(test)]
mod revision_tests {
    use super::*;

    #[test]
    fn baseline_retains_tracked_files_and_bytes_despite_export_attributes() {
        let repo = tempfile::tempdir().unwrap();
        let root = repo.path();
        for args in [
            vec!["init", "--quiet"],
            vec!["config", "user.name", "Tests"],
            vec!["config", "user.email", "tests@example.com"],
        ] {
            assert!(Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success());
        }
        std::fs::write(
            root.join(".gitattributes"),
            "hidden.py export-ignore\nexpanded.py export-subst\n",
        )
        .unwrap();
        std::fs::write(root.join("hidden.py"), "hidden = True\n").unwrap();
        std::fs::write(root.join("expanded.py"), "value = '$Format:%H$'\n").unwrap();
        assert!(Command::new("git")
            .current_dir(root)
            .args(["add", "."])
            .status()
            .unwrap()
            .success());
        assert!(Command::new("git")
            .current_dir(root)
            .args(["commit", "--quiet", "-m", "base"])
            .status()
            .unwrap()
            .success());
        let snapshot = archive_baseline_tree(root, "HEAD").unwrap();
        assert_eq!(
            std::fs::read(snapshot.path().join("hidden.py")).unwrap(),
            b"hidden = True\n"
        );
        assert_eq!(
            std::fs::read(snapshot.path().join("expanded.py")).unwrap(),
            b"value = '$Format:%H$'\n"
        );
    }
}
