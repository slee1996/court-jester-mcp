use std::fmt::Write as _;

use crate::types::{FunctionInfo, Language, NativeFuzzEngine};

use super::is_api_surface;
use super::typescript::ts_call_with_args;

#[derive(Debug, Clone)]
pub struct NativeFuzzPlan {
    pub code: String,
    pub engine: NativeFuzzEngine,
    pub target_count: usize,
}

fn python_native_argument(type_annotation: Option<&str>) -> Option<&'static str> {
    let normalized = type_annotation
        .unwrap_or("str")
        .to_ascii_lowercase()
        .replace(' ', "");
    match normalized.as_str() {
        "bool" => Some("_cj_data.ConsumeBool()"),
        "int" => Some("_cj_data.ConsumeInt(8)"),
        "float" => Some("_cj_data.ConsumeFloat()"),
        "str" | "string" | "any" => Some("_cj_data.ConsumeUnicodeNoSurrogates(64)"),
        "bytes" => Some("_cj_data.ConsumeBytes(64)"),
        "bytearray" => Some("bytearray(_cj_data.ConsumeBytes(64))"),
        "list[int]" | "typing.list[int]" => Some("_cj_data.ConsumeIntList(8, 8)"),
        "list[str]" | "typing.list[str]" => Some(
            "[_cj_data.ConsumeUnicodeNoSurrogates(16) for _ in range(_cj_data.ConsumeIntInRange(0, 4))]",
        ),
        "list[bool]" | "typing.list[bool]" => Some(
            "[_cj_data.ConsumeBool() for _ in range(_cj_data.ConsumeIntInRange(0, 8))]",
        ),
        _ => None,
    }
}

fn typescript_native_argument(type_annotation: Option<&str>) -> Option<&'static str> {
    let normalized = type_annotation
        .unwrap_or("unknown")
        .to_ascii_lowercase()
        .replace(' ', "");
    match normalized.as_str() {
        "number" => Some("_cj_data.number()"),
        "string" | "unknown" | "any" => Some("_cj_data.string()"),
        "boolean" | "bool" => Some("_cj_data.boolean()"),
        "bigint" => Some("BigInt(_cj_data.integer())"),
        "uint8array" => Some("_cj_data.bytes()"),
        "buffer" => Some("Buffer.from(_cj_data.bytes())"),
        "number[]" | "array<number>" => Some("_cj_data.array(() => _cj_data.number())"),
        "string[]" | "array<string>" => Some("_cj_data.array(() => _cj_data.string())"),
        "boolean[]" | "array<boolean>" => Some("_cj_data.array(() => _cj_data.boolean())"),
        "date" => Some("new Date(Math.abs(_cj_data.integer()) % 4102444800000)"),
        _ => None,
    }
}

fn synthesize_python_native_fuzz(selected_functions: &[&FunctionInfo]) -> Option<NativeFuzzPlan> {
    let targets: Vec<(&FunctionInfo, Vec<&'static str>)> = selected_functions
        .iter()
        .copied()
        .filter(|func| !func.is_nested && (!func.is_method || func.invocation_target.is_some()))
        .filter_map(|func| {
            let arguments = func
                .params
                .iter()
                .filter(|param| !param.is_variadic())
                .map(|param| python_native_argument(param.type_annotation.as_deref()))
                .collect::<Option<Vec<_>>>()?;
            Some((func, arguments))
        })
        .collect();
    if targets.is_empty() {
        return None;
    }

    let mut code = format!(
        r#"

# -- Court Jester optional Atheris adapter ------------------------------------
import atheris as _cj_atheris
import json as _cj_native_json
import sys as _cj_native_sys

{value_codec}

def _cj_native_emit(function, line, arguments, error, data, call):
    body = (
        "import json as _cj_replay_json\n"
        + "_cj_reproduced = False\n_cj_passed = False\ntry:\n    " + call
        + "\n    _cj_passed = True\nexcept Exception as _cj_error:\n"
        + "    _cj_reproduced = (type(_cj_error).__qualname__ == " + repr(type(error).__qualname__)
        + " and str(_cj_error) == " + repr(str(error)) + ")\n"
        + "print('__COURT_JESTER_REPLAY_JSON__')\n"
        + "print(_cj_replay_json.dumps(dict(reproduced=_cj_reproduced, check_passed=_cj_passed, severity='crash', oracle_kind='runtime_contract', category='exception')))\n"
    )
    payload = {{
        "function": function,
        "line": line,
        "protocol_version": 3,
        "argument_snapshots": arguments,
        "replay_body": body,
        "input": bytes(data).hex(),
        "error_type": type(error).__name__,
        "message": str(error),
    }}
    print("__COURT_JESTER_NATIVE_FINDING__" + _cj_native_json.dumps(payload, ensure_ascii=True))

def TestOneInput(data):
    _cj_data = _cj_atheris.FuzzedDataProvider(data)
    _cj_target = _cj_data.ConsumeIntInRange(0, {last_target})
"#,
        last_target = targets.len() - 1,
        value_codec = include_str!("native/python_value.py")
    );

    for (index, (func, arguments)) in targets.iter().enumerate() {
        let branch = if index == 0 { "if" } else { "elif" };
        let call_args = func
            .params
            .iter()
            .filter(|param| !param.is_variadic())
            .enumerate()
            .map(|(argument_index, param)| {
                if param.keyword_only {
                    format!("{}=_cj_args[{argument_index}]", param.name)
                } else {
                    format!("_cj_args[{argument_index}]")
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        let function_label =
            serde_json::to_string(&func.name).unwrap_or_else(|_| "\"unknown\"".into());
        let target = func.invocation_target.as_deref().unwrap_or(&func.name);
        let replay_call = serde_json::to_string(&format!("{target}({call_args})")).unwrap();
        let _ = writeln!(
            code,
            "    {branch} _cj_target == {index}:\n        _cj_args = [{}]\n        _cj_snapshots = [_cj_native_value(value) for value in _cj_args]\n        try:\n            {}({call_args})\n        except Exception as _cj_error:\n            _cj_native_emit({function_label}, {}, _cj_snapshots, _cj_error, data, {replay_call})\n            raise",
            arguments.join(", "),
            target,
            func.line,
        );
    }
    code.push_str(
        "\n_cj_atheris.instrument_all()\n_cj_atheris.Setup(_cj_native_sys.argv, TestOneInput)\n_cj_atheris.Fuzz()\n",
    );

    Some(NativeFuzzPlan {
        code,
        engine: NativeFuzzEngine::Atheris,
        target_count: targets.len(),
    })
}

fn synthesize_typescript_native_fuzz(
    selected_functions: &[&FunctionInfo],
) -> Option<NativeFuzzPlan> {
    let targets: Vec<(&FunctionInfo, Vec<&'static str>)> = selected_functions
        .iter()
        .copied()
        .filter(|func| is_api_surface(func))
        .filter_map(|func| {
            let arguments = func
                .params
                .iter()
                .filter(|param| !param.is_variadic())
                .map(|param| typescript_native_argument(param.type_annotation.as_deref()))
                .collect::<Option<Vec<_>>>()?;
            Some((func, arguments))
        })
        .collect();
    if targets.is_empty() {
        return None;
    }

    let mut code = format!(
        r#"

// -- Court Jester optional Jazzer.js adapter ---------------------------------
class _CourtJesterNativeInput {{
  private offset = 1;
  constructor(private readonly data: Uint8Array) {{}}
  private take(length: number): Uint8Array {{
    const available = Math.max(0, Math.min(length, this.data.length - this.offset));
    const value = this.data.slice(this.offset, this.offset + available);
    this.offset += available;
    return value;
  }}
  integer(): number {{
    const bytes = this.take(6);
    let value = 0;
    for (const byte of bytes) value = value * 256 + byte;
    return value - 2 ** 47;
  }}
  number(): number {{
    const value = this.integer();
    return this.boolean() ? value / 1000 : value;
  }}
  boolean(): boolean {{
    return (this.take(1)[0] ?? 0) % 2 === 1;
  }}
  bytes(): Uint8Array {{
    const length = (this.take(1)[0] ?? 0) % 65;
    return this.take(length);
  }}
  string(): string {{
    return new TextDecoder("utf-8", {{ fatal: false }}).decode(this.bytes());
  }}
  array<T>(generate: () => T): T[] {{
    const length = (this.take(1)[0] ?? 0) % 9;
    return Array.from({{ length }}, generate);
  }}
}}

{value_codec}

function _cjNativeEmit(functionName: string, line: number, args: any[], error: unknown, input: Uint8Array, call: string): void {{
  let match: string | null = null;
  if (error instanceof Error) {{
    match = "_cj_error instanceof Error && _cj_error.constructor.name === " + JSON.stringify(error.constructor.name)
      + " && _cj_error.message === " + JSON.stringify(error.message);
  }} else if (error === null || ["undefined", "string", "boolean", "number", "bigint"].includes(typeof error)) {{
    match = "Object.is(_cj_error, " + (_cjNativeValue(error) as any).expression + ")";
  }}
  const body = match === null ? null : "let _cj_reproduced = false, _cj_passed = false;\ntry {{ await " + call
    + "; _cj_passed = true; }} catch (_cj_error) {{ _cj_reproduced = (" + match + "); }}\n"
    + "console.log('__COURT_JESTER_REPLAY_JSON__');\n"
    + "console.log(JSON.stringify({{reproduced:_cj_reproduced,check_passed:_cj_passed,severity:'crash',oracle_kind:'runtime_contract',category:'exception'}}));\n";
  const payload = {{
    function: functionName,
    line,
    protocol_version: 3,
    argument_snapshots: args,
    replay_body: body,
    input: Array.from(input, (byte) => byte.toString(16).padStart(2, "0")).join(""),
    error_type: error instanceof Error ? error.constructor.name : typeof error,
    message: error instanceof Error ? error.message : String(error),
  }};
  console.log("__COURT_JESTER_NATIVE_FINDING__" + JSON.stringify(payload));
}}

export async function fuzz(data: Uint8Array): Promise<void> {{
  const _cj_data = new _CourtJesterNativeInput(data);
  const _cj_target = (data[0] ?? 0) % {target_count};
"#,
        target_count = targets.len(),
        value_codec = include_str!("native/typescript_value.ts")
    );

    for (index, (func, arguments)) in targets.iter().enumerate() {
        let branch = if index == 0 { "if" } else { "else if" };
        let arg_names = (0..arguments.len())
            .map(|argument_index| format!("_cj_args[{argument_index}]"))
            .collect::<Vec<_>>();
        let arg_refs = arg_names.iter().map(String::as_str).collect::<Vec<_>>();
        let call = ts_call_with_args(func, &arg_refs);
        let replay_call = serde_json::to_string(&call).unwrap();
        let function_label =
            serde_json::to_string(&func.name).unwrap_or_else(|_| "\"unknown\"".into());
        let _ = writeln!(
            code,
            "  {branch} (_cj_target === {index}) {{\n    const _cj_args: unknown[] = [{}];\n    const _cj_snapshots = _cj_args.map(_cjNativeValue);\n    try {{\n      await {call};\n    }} catch (_cj_error: unknown) {{\n      _cjNativeEmit({function_label}, {}, _cj_snapshots, _cj_error, data, {replay_call});\n      throw _cj_error;\n    }}\n  }}",
            arguments.join(", "),
            func.line,
        );
    }
    code.push_str("}\n");

    Some(NativeFuzzPlan {
        code,
        engine: NativeFuzzEngine::Jazzer,
        target_count: targets.len(),
    })
}

pub fn synthesize_native_fuzz(
    language: &Language,
    selected_functions: &[&FunctionInfo],
    engine: NativeFuzzEngine,
) -> Option<NativeFuzzPlan> {
    match (language, engine) {
        (Language::Python, NativeFuzzEngine::Auto | NativeFuzzEngine::Atheris) => {
            synthesize_python_native_fuzz(selected_functions)
        }
        (Language::TypeScript, NativeFuzzEngine::Auto | NativeFuzzEngine::Jazzer) => {
            synthesize_typescript_native_fuzz(selected_functions)
        }
        _ => None,
    }
}
