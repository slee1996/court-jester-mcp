"""Bounded candidate generation and selection for the Jev comparison harness.

This module deliberately owns no target execution. It produces existing JSON
argument rows; Court Jester remains responsible for binding, admission, running
the target, finding classification, and replay evidence.
"""

from __future__ import annotations

import hashlib
import itertools
import json
import math
import random
import time
import urllib.request
from collections import defaultdict
from pathlib import Path
from typing import Any, Iterable


PROTOCOL_VERSION = 1
DEFAULT_MAX_POOL = 64
DEFAULT_PER_SURFACE = 8
DEFAULT_JEV_ENDPOINT = "https://ai-gateway.vercel.sh/typesafe/v1/systemone"
DEFAULT_JEV_MODEL = "typesafe-ai/jev"
SCORE_LEVELS = [
    "Irrelevant, duplicate, or ordinary behavior already represented",
    "Ordinary valid behavior worth one exploratory call",
    "A type or domain boundary likely to exercise a different path",
    "An interacting boundary likely to expose unchecked behavior",
]
CALIBRATED_SCORE_LEVELS = [
    "Low: ordinary valid behavior with no distinctive boundary signal",
    "Moderate: a useful type or domain boundary, but unlikely to violate the public contract",
    "High: a concrete boundary such as empty, whitespace, null, false, zero, malformed, or oversized data",
    "Very high: a boundary that directly stresses a likely unchecked operation or contract invariant",
]
CALIBRATED_POLICY = (
    "Rank only the supplied candidates by probability of exposing an independently observable "
    "violation of the public contract under a fixed execution budget. Prioritize semantic and "
    "boundary risk over novelty or unusual-looking values. Treat empty, whitespace-only, null, "
    "false, zero, malformed, Unicode, delimiter, and oversized values as distinct hypotheses. "
    "Do not reward a candidate merely because it is novel. The retained corpus has already been "
    "executed, so prefer an unrepresented boundary. Do not invent candidates."
)


def canonical_json(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))


def digest(value: Any) -> str:
    return hashlib.sha256(canonical_json(value).encode("utf-8")).hexdigest()


def surface_id(target: dict[str, Any]) -> str:
    return f"{target.get('function', '')}:{target.get('line', '')}"


def _risk_tags(value: Any) -> list[str]:
    tags: list[str] = []
    if value is None:
        return ["null"]
    if isinstance(value, bool):
        return ["explicit_false" if not value else "explicit_true"]
    if isinstance(value, (int, float)):
        if value == 0:
            tags.append("zero")
        if value < 0:
            tags.append("negative")
        if value in {1, -1}:
            tags.append("unit_boundary")
        return tags or ["ordinary_number"]
    if isinstance(value, str):
        if value == "":
            tags.extend(["empty", "zero_length"])
        elif value.strip() == "":
            tags.extend(["whitespace_only", "zero_information"])
        if len(value) == 1:
            tags.append("singleton")
        if value.casefold() != value:
            tags.append("case_variant")
        if value.isdigit() or (value.startswith("-") and value[1:].isdigit()):
            tags.append("numeric_looking")
        if value.casefold() in {"null", "none", "undefined", "nan"}:
            tags.append("null_like_literal")
        if any(ord(character) > 127 for character in value):
            tags.append("unicode")
        if any(character in value for character in "/\\.:@"):
            tags.append("delimiter")
        if len(value) >= 10:
            tags.append("oversized_or_long")
        return tags or ["ordinary_string"]
    if isinstance(value, (list, tuple, set)):
        return ["empty_collection" if len(value) == 0 else "collection"]
    if isinstance(value, dict):
        return ["empty_object" if not value else "object"]
    return ["other"]


def _annotated_candidate(candidate: dict[str, Any]) -> dict[str, Any]:
    return {
        **candidate,
        "risk_tags": {
            f"argument_{index}": _risk_tags(value)
            for index, value in enumerate(candidate.get("arguments", []))
        },
    }


def _value_pool(annotation: Any, optional: bool = False) -> list[Any]:
    text = str(annotation or "").lower()
    if any(token in text for token in ("str", "string", "text")):
        values: list[Any] = ["", " ", "a", "A", "0", "null", "admin", "a/b", "é", "x" * 10]
    elif any(token in text for token in ("bool", "boolean")):
        values = [False, True]
    elif any(token in text for token in ("int", "integer")):
        values = [0, -1, 1, 2, 10, 2_147_483_647, -2_147_483_648]
    elif any(token in text for token in ("float", "number", "decimal")):
        values = [0, -1, 1, 0.5, 2.5]
    elif any(token in text for token in ("list", "array", "tuple", "set")):
        values = [[], [0], [None], [""], ["a", "b"]]
    elif any(token in text for token in ("dict", "map", "object", "record")):
        values = [{}, {"key": ""}, {"key": None}, {"key": "value"}]
    else:
        values = [None, "", 0, False, {}]
    if optional and None not in values:
        values.insert(0, None)
    return values


def _domain_values(node: Any, limit: int = 24) -> list[Any]:
    """Extract only JSON-representable domain evidence from VerificationPlan IR."""
    if not isinstance(node, dict):
        return []
    if len(node) != 1:
        return []
    kind, payload = next(iter(node.items()))
    if kind == "literal" and isinstance(payload, list):
        return [item["json_value"] for item in payload if isinstance(item, dict) and "json_value" in item][:limit]
    if kind == "union" and isinstance(payload, list):
        values: list[Any] = []
        for child in payload:
            for value in _domain_values(child, limit):
                if value not in values:
                    values.append(value)
                if len(values) >= limit:
                    return values
        return values
    if kind == "nullable":
        values = [None]
        values.extend(value for value in _domain_values(payload, limit) if value is not None)
        return values[:limit]
    if kind == "boolean":
        return [False, True]
    if kind in {"integer", "big_int"}:
        return [0, -1, 1, 2, 10, 2_147_483_647, -2_147_483_648]
    if kind == "float":
        return [0, -1, 1, 0.5, 2.5]
    if kind == "string":
        return ["", " ", "a", "A", "0", "null", "admin", "a/b", "é", "x" * 10]
    if kind == "array":
        return [[], [0], [None], [""], ["a", "b"]]
    if kind in {"object", "instance"} and isinstance(payload, list):
        fields = payload if kind == "object" else payload[1] if len(payload) == 2 and isinstance(payload[1], list) else []
        if not all(isinstance(field, dict) for field in fields):
            return []
        rows: list[dict[str, Any]] = [{}]
        for field in fields:
            name = field.get("name")
            if not isinstance(name, str):
                continue
            field_values = _domain_values(field.get("domain"), 8) or [None]
            next_rows: list[dict[str, Any]] = []
            for row in rows:
                for value in field_values:
                    next_rows.append({**row, name: value})
                    if len(next_rows) >= limit:
                        break
                if len(next_rows) >= limit:
                    break
            rows = next_rows
        return rows[:limit]
    return []


def _set_path(root: dict[str, Any], path: list[str], value: Any) -> dict[str, Any]:
    result = dict(root)
    cursor = result
    for component in path[:-1]:
        child = cursor.get(component)
        child = dict(child) if isinstance(child, dict) else {}
        cursor[component] = child
        cursor = child
    if path:
        cursor[path[-1]] = value
    return result


def _predicate_values(target: dict[str, Any], parameter_name: str, limit: int = 24) -> list[Any]:
    predicates = [
        item for item in target.get("predicates", [])
        if isinstance(item, dict) and item.get("parameter") == parameter_name
    ]
    if not predicates:
        return []
    direct_values: list[Any] = []
    nested_predicates: list[tuple[list[str], Any]] = []
    for predicate in predicates:
        path = predicate.get("property_path")
        value = predicate.get("value")
        if isinstance(path, list) and all(isinstance(item, str) for item in path):
            nested_predicates.append((path, value))
        else:
            direct_values.append(value)
    rows: list[Any] = [None]
    for path, value in nested_predicates:
        next_rows: list[Any] = []
        for row in rows:
            base = row if isinstance(row, dict) else {}
            next_rows.append(_set_path(base, path, value))
            if len(next_rows) >= limit:
                break
        rows = next_rows
    nested_values = [row for row in rows if row is not None]
    return (direct_values + nested_values)[:limit]


def _target_candidates(
    target: dict[str, Any],
    retained: Iterable[list[Any]],
    limit: int,
    domains: list[dict[str, Any]] | None = None,
) -> list[dict[str, Any]]:
    parameters = [item for item in target.get("parameters", []) if isinstance(item, dict)]
    domain_by_parameter = {
        item.get("parameter"): item.get("domain")
        for item in domains or []
        if isinstance(item, dict) and isinstance(item.get("parameter"), str)
    }
    parameter_values: list[list[Any]] = []
    for item in parameters:
        if item.get("keyword_only") or item.get("variadic"):
            continue
        predicate_values = _predicate_values(target, item.get("name", ""))
        evidence = _domain_values(domain_by_parameter.get(item.get("name")))
        generic = _value_pool(item.get("type"), bool(item.get("optional")))
        evidence = predicate_values + [value for value in evidence if value not in predicate_values]
        values = evidence + [value for value in generic if value not in evidence]
        parameter_values.append(values)
    rows = itertools.product(*parameter_values) if parameter_values else [()]
    retained_rows = {canonical_json(row) for row in retained}
    candidates: list[dict[str, Any]] = []
    for row in rows:
        arguments = list(row)
        if canonical_json(arguments) in retained_rows:
            continue
        candidate_envelope = {
            "surface_id": surface_id(target),
            "arguments": arguments,
            "provenance": ["domain_evidence"] if any(
                canonical_json(arguments[index]) in {
                    canonical_json(value) for value in _domain_values(domain_by_parameter.get(item.get("name")))
                }
                for index, item in enumerate(parameters)
                if not item.get("keyword_only") and not item.get("variadic")
            ) else ["generic_type_boundary"],
        }
        candidates.append(
            {
                "id": f"c_{digest(candidate_envelope)[:12]}",
                "function": target.get("function"),
                "line": target.get("line"),
                "arguments": arguments,
                "provenance": candidate_envelope["provenance"],
            }
        )
        if len(candidates) >= limit:
            break
    return candidates


def build_candidate_pool(prompt: dict[str, Any], max_pool: int = DEFAULT_MAX_POOL) -> list[dict[str, Any]]:
    retained = prompt.get("retained_corpus")
    retained_by_surface = retained if isinstance(retained, dict) else {}
    context = prompt.get("context")
    parameter_domains = context.get("parameter_domains", []) if isinstance(context, dict) else []
    domains_by_surface: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for item in parameter_domains:
        if isinstance(item, dict) and isinstance(item.get("surface_id"), str):
            domains_by_surface[item["surface_id"]].append(item)
    pool: list[dict[str, Any]] = []
    per_target = max(1, max_pool // max(1, len(prompt.get("targets") or [])))
    for target in prompt.get("targets") or []:
        if not isinstance(target, dict):
            continue
        rows = retained_by_surface.get(surface_id(target), [])
        target_pool = _target_candidates(
            target,
            rows if isinstance(rows, list) else [],
            per_target,
            domains_by_surface.get(surface_id(target), []),
        )
        pool.extend(target_pool)
    return pool[:max_pool]


def _round_robin(pool: list[dict[str, Any]], per_surface: int) -> list[dict[str, Any]]:
    grouped: dict[str, list[dict[str, Any]]] = defaultdict(list)
    order: list[str] = []
    for item in pool:
        key = f"{item.get('function')}:{item.get('line')}"
        if key not in grouped:
            order.append(key)
        grouped[key].append(item)
    selected: list[dict[str, Any]] = []
    for index in range(per_surface):
        for key in order:
            rows = grouped[key]
            if index < len(rows):
                selected.append(rows[index])
    return selected


def local_order(pool: list[dict[str, Any]], per_surface: int = DEFAULT_PER_SURFACE) -> list[dict[str, Any]]:
    return _round_robin(pool, per_surface)


def random_order(pool: list[dict[str, Any]], seed: int, per_surface: int = DEFAULT_PER_SURFACE) -> list[dict[str, Any]]:
    shuffled = list(pool)
    random.Random(seed).shuffle(shuffled)
    return _round_robin(shuffled, per_surface)


def _group(pool: list[dict[str, Any]]) -> dict[str, list[dict[str, Any]]]:
    groups: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for item in pool:
        key = f"{item.get('function')}:{item.get('line')}"
        groups[key].append(item)
    return groups


def _key_from_file(path: str | None) -> str:
    if not path:
        raise ValueError("Jev live selection requires --key-file")
    key = Path(path).read_text(encoding="utf-8").splitlines()[0].strip()
    if not key:
        raise ValueError("Jev key file is empty")
    return key


def _jev_request(
    prompt: dict[str, Any],
    candidates: list[dict[str, Any]],
    endpoint: str,
    model: str,
    key_file: str,
    timeout: float,
    calibrated: bool = False,
) -> tuple[dict[str, Any], int]:
    started = time.monotonic()
    request_candidates = [_annotated_candidate(item) for item in candidates] if calibrated else candidates
    groups = _group(request_candidates)
    questions: dict[str, Any] = {}
    for candidate in request_candidates:
        question_id = f"candidate_{candidate['id']}"
        questions[question_id] = {
            "type": "score",
            "instructions": {
                "candidate": candidate,
                "question": (
                    CALIBRATED_POLICY
                    if calibrated
                    else "How valuable is this existing candidate for finding an independently observable boundary failure?"
                ),
            },
            "criteria": CALIBRATED_SCORE_LEVELS if calibrated else SCORE_LEVELS,
        }
    state = {
        "language": prompt.get("language"),
        "targets": prompt.get("targets", []),
        "context": prompt.get("context", {}),
        "retained_corpus": prompt.get("retained_corpus", {}),
        "candidate_pool": request_candidates,
        "surface_groups": {key: [item["id"] for item in value] for key, value in groups.items()},
    }
    if calibrated:
        state["selection_policy"] = CALIBRATED_POLICY
    payload = {"model": model, "state": state, "questions": questions}
    request = urllib.request.Request(
        endpoint,
        data=canonical_json(payload).encode("utf-8"),
        headers={
            "Authorization": f"Bearer {_key_from_file(key_file)}",
            "Content-Type": "application/json",
        },
        method="POST",
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        body = json.load(response)
    return body, int((time.monotonic() - started) * 1000)


def jev_order(
    prompt: dict[str, Any],
    pool: list[dict[str, Any]],
    *,
    key_file: str | None,
    endpoint: str = DEFAULT_JEV_ENDPOINT,
    model: str = DEFAULT_JEV_MODEL,
    timeout: float = 2.0,
    per_surface: int = DEFAULT_PER_SURFACE,
    arm: str = "jev",
    calibrated: bool = False,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    if not pool:
        return [], {"arm": arm, "pool_count": 0, "selected": []}
    try:
        response, latency_ms = _jev_request(
            prompt,
            pool,
            endpoint,
            model,
            key_file or "",
            timeout,
            calibrated=calibrated,
        )
        answers = response.get("answers")
        if not isinstance(answers, dict):
            raise ValueError("Jev response did not contain an answers map")
        expected_answer_ids = {f"candidate_{candidate['id']}" for candidate in pool}
        if set(answers) != expected_answer_ids:
            raise ValueError("Jev response contained missing or foreign answer IDs")
        scored: list[dict[str, Any]] = []
        for candidate in pool:
            answer = answers.get(f"candidate_{candidate['id']}")
            score = answer.get("score") if isinstance(answer, dict) else None
            if isinstance(score, bool) or not isinstance(score, (int, float)) or not math.isfinite(score):
                raise ValueError(f"Jev omitted a finite score for {candidate['id']}")
            confidence = answer.get("confidence") if isinstance(answer, dict) else None
            scored.append({**candidate, "score": float(score), "confidence": confidence})
        scored.sort(key=lambda item: (-item["score"], item["id"]))
        selected = _round_robin(scored, per_surface)
        return selected, {
            "arm": arm,
            "prompt_variant": "calibrated" if calibrated else "baseline",
            "pool_count": len(pool),
            "selected": [{"id": item["id"], "score": item["score"], "confidence": item["confidence"]} for item in selected],
            "latency_ms": latency_ms,
            "model_requested": model,
            "model_returned": response.get("model"),
            "usage": response.get("usage"),
            "request_digest": digest(
                {"state": prompt, "candidates": pool, "prompt_variant": "calibrated" if calibrated else "baseline"}
            ),
            "fallback": False,
        }
    except Exception as error:
        selected = local_order(pool, per_surface)
        return selected, {
            "arm": arm,
            "prompt_variant": "calibrated" if calibrated else "baseline",
            "pool_count": len(pool),
            "selected": [{"id": item["id"], "fallback_rank": index} for index, item in enumerate(selected)],
            "latency_ms": 0,
            "model_requested": model,
            "request_digest": digest(
                {"state": prompt, "candidates": pool, "prompt_variant": "calibrated" if calibrated else "baseline"}
            ),
            "fallback": True,
            "fallback_reason": type(error).__name__,
        }


def hybrid_order(
    prompt: dict[str, Any],
    pool: list[dict[str, Any]],
    *,
    key_file: str | None,
    endpoint: str = DEFAULT_JEV_ENDPOINT,
    model: str = DEFAULT_JEV_MODEL,
    timeout: float = 2.0,
    per_surface: int = DEFAULT_PER_SURFACE,
    arm: str = "hybrid",
    calibrated: bool = False,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    """Keep one deterministic local anchor per surface, then rank the rest with Jev."""
    if not pool:
        return [], {"arm": arm, "pool_count": 0, "selected": [], "fallback": False}
    if per_surface <= 1:
        selected = local_order(pool, per_surface)
        return selected, {
            "arm": arm,
            "pool_count": len(pool),
            "local_reserve": 1,
            "local_selected": [item["id"] for item in selected],
            "jev": {
                "arm": "jev-calibrated" if calibrated else "jev",
                "prompt_variant": "calibrated" if calibrated else "baseline",
                "pool_count": 0,
                "selected": [],
                "fallback": False,
            },
            "fallback": False,
        }

    groups = _group(pool)
    anchors = [rows[0] for rows in groups.values() if rows]
    anchor_ids = {item["id"] for item in anchors}
    remaining = [item for item in pool if item["id"] not in anchor_ids]
    jev_selected, jev_metadata = jev_order(
        prompt,
        remaining,
        key_file=key_file,
        endpoint=endpoint,
        model=model,
        timeout=timeout,
        per_surface=per_surface - 1,
        arm="jev-calibrated" if calibrated else "jev",
        calibrated=calibrated,
    )
    selected = _round_robin(anchors + jev_selected, per_surface)
    return selected, {
        "arm": arm,
        "pool_count": len(pool),
        "local_reserve": 1,
        "local_selected": [item["id"] for item in anchors],
        "jev": jev_metadata,
        "fallback": bool(jev_metadata.get("fallback")),
    }


def select_candidates(
    prompt: dict[str, Any],
    arm: str,
    *,
    seed: int = 0,
    key_file: str | None = None,
    endpoint: str = DEFAULT_JEV_ENDPOINT,
    model: str = DEFAULT_JEV_MODEL,
    timeout: float = 2.0,
    max_pool: int = DEFAULT_MAX_POOL,
    per_surface: int = DEFAULT_PER_SURFACE,
) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    pool = build_candidate_pool(prompt, max_pool)
    if arm == "local-order":
        selected = local_order(pool, per_surface)
        metadata = {"arm": arm, "pool_count": len(pool), "fallback": False}
    elif arm == "random":
        selected = random_order(pool, seed, per_surface)
        metadata = {"arm": arm, "pool_count": len(pool), "seed": seed, "fallback": False}
    elif arm in {"jev", "jev-calibrated"}:
        selected, metadata = jev_order(
            prompt,
            pool,
            key_file=key_file,
            endpoint=endpoint,
            model=model,
            timeout=timeout,
            per_surface=per_surface,
            arm=arm,
            calibrated=arm == "jev-calibrated",
        )
    elif arm in {"hybrid", "hybrid-calibrated"}:
        selected, metadata = hybrid_order(
            prompt,
            pool,
            key_file=key_file,
            endpoint=endpoint,
            model=model,
            timeout=timeout,
            per_surface=per_surface,
            arm=arm,
            calibrated=arm == "hybrid-calibrated",
        )
    else:
        raise ValueError(f"unknown comparison arm: {arm}")
    return selected, {
        **metadata,
        "protocol_version": PROTOCOL_VERSION,
        "pool_digest": digest(pool),
        "selected_ids": [item["id"] for item in selected],
        "candidate_pool": pool,
    }
