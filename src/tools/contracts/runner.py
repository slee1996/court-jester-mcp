"""Version-one reviewed contract boundary shared by all search engines."""
import os
import sys

# Bootstrap verifier dependencies independently of files such as project
# random.py/json.py. Target imports later use the owned project's real names.
_ORIGINAL_PATH = sys.path[:]
_ARTIFACT_ROOT = os.path.dirname(os.path.realpath(__file__))
_BOOTSTRAP_ROOTS = {_ARTIFACT_ROOT, os.path.realpath(os.getcwd())}
_RUNTIME_PATH = [path for path in sys.path if not any(os.path.realpath(path or os.getcwd()) == root or os.path.realpath(path or os.getcwd()).startswith(root + os.sep) for root in _BOOTSTRAP_ROOTS)]
sys.path[:] = _RUNTIME_PATH
try:
    import ast
    import contextlib
    import doctest
    import hashlib
    import importlib.util
    import inspect
    import json
    import math
    import marshal
    import platform
    import random
    import re
finally:
    sys.path[:] = _ORIGINAL_PATH

PREFIX = "CJ_CONTRACT_RESULT "

@contextlib.contextmanager
def runtime_import_context():
    prior = sys.path[:]
    sys.path[:] = _RUNTIME_PATH
    try:
        yield
    finally:
        sys.path[:] = prior



class Unsupported(Exception):
    pass


class Budget(Exception):
    pass


def decode(value):
    if isinstance(value, dict):
        if set(value) == {"$integer"}:
            return int(value["$integer"])
        if set(value) == {"$float"}:
            return float.fromhex(value["$float"])
        if set(value) == {"$tuple"}:
            return tuple(decode(v) for v in value["$tuple"])
        if set(value) == {"$object"}:
            return {k: decode(v) for k, v in value["$object"].items()}
        return {k: decode(v) for k, v in value.items()}
    if isinstance(value, list):
        return [decode(v) for v in value]
    return value


def encode(value):
    if value is None or type(value) in (str, bool):
        return value
    if type(value) is int:
        return {"$integer": str(value)} if abs(value) > 9007199254740991 else value
    if type(value) is float and math.isfinite(value):
        return {"$float": value.hex()}
    if type(value) is tuple:
        return {"$tuple": [encode(v) for v in value]}
    if type(value) is list:
        return [encode(v) for v in value]
    if type(value) is dict and all(type(k) is str for k in value):
        encoded = {k: encode(v) for k, v in sorted(value.items())}
        return {"$object": encoded} if len(value) == 1 and next(iter(value)) in ("$integer", "$float", "$tuple", "$object") else encoded
    raise Unsupported("oracle result is not a losslessly supported JSON/Python value: " + type(value).__name__)


def equal(left, right):
    return type(left) is type(right) and (all(equal(a, b) for a, b in zip(left, right)) and len(left) == len(right) if isinstance(left, (list, tuple)) else (left.keys() == right.keys() and all(equal(left[k], right[k]) for k in left) if isinstance(left, dict) else left == right))


def validate_must_raise_spec(spec):
    if not isinstance(spec, dict):
        raise Unsupported("must_raise specification must be an object")
    types = spec.get("exception_types")
    if not isinstance(types, list) or not types or any(type(name) is not str or not name.strip() for name in types):
        raise Unsupported("must_raise requires a non-empty list of non-empty exception_types strings")
    pattern = spec.get("match")
    if pattern is not None:
        if type(pattern) is not str:
            raise Unsupported("must_raise match must be a string")
        try:
            re.compile(pattern)
        except re.error as error:
            raise Unsupported("invalid must_raise match regex: " + str(error))


def format_must_raise_expected(spec):
    types_label = " | ".join(spec["exception_types"])
    pattern = spec.get("match")
    if pattern is not None:
        return f"raises {types_label} matching {pattern!r}"
    return f"raises {types_label}"


def exception_matches_types(error_obj, exception_types):
    names = set()
    for cls in type(error_obj).__mro__:
        if not issubclass(cls, BaseException):
            continue
        names.add(cls.__name__)
        names.add(cls.__qualname__)
        module = getattr(cls, "__module__", None)
        if module and module != "builtins":
            names.add(f"{module}.{cls.__name__}")
            names.add(f"{module}.{cls.__qualname__}")
    return any(expected in names for expected in exception_types)


def evaluate_must_raise(raised_error, spec):
    expected_text = format_must_raise_expected(spec)
    types_label = " | ".join(spec["exception_types"])
    if raised_error is None:
        return False, expected_text, f"did not raise expected {types_label}"
    if not exception_matches_types(raised_error, spec["exception_types"]):
        return False, expected_text, f"raised {type(raised_error).__qualname__} instead of expected {types_label}"
    pattern = spec.get("match")
    if pattern is not None and re.search(pattern, str(raised_error)) is None:
        return False, expected_text, f"raised {type(raised_error).__qualname__} whose message {str(raised_error)!r} did not match {pattern!r}"
    return True, expected_text, None


def integer_bound(domain, name):
    if name not in domain:
        return None
    value = domain[name]
    if type(value) not in (int, str) or (isinstance(value, str) and (not value or value.lstrip("-").isdigit() is False)):
        raise Unsupported("integer bounds require decimal strings or integers")
    return int(value)


def validate_domain(d):
    if not isinstance(d, dict):
        raise Unsupported("domain must be an object")
    kind = d.get("type")
    allowed = {"integer": {"type", "min", "max"}, "string": {"type", "alphabet", "min_size", "max_size"}, "array": {"type", "items", "min_size", "max_size"}, "object": {"type", "properties"}, "enum": {"type", "values"}, "boolean": {"type"}, "null": {"type"}}
    if kind in allowed and set(d) - allowed[kind]:
        raise Unsupported("unknown domain constraint: " + ", ".join(sorted(set(d) - allowed[kind])))
    if kind == "integer":
        lo, hi = integer_bound(d, "min"), integer_bound(d, "max")
        if lo is not None and hi is not None and lo > hi:
            raise Unsupported("integer min exceeds max")
    elif kind in ("string", "array"):
        lo, hi = d.get("min_size", 0), d.get("max_size", 32)
        if type(lo) is not int or type(hi) is not int or not 0 <= lo <= hi <= 100000:
            raise Unsupported("size bounds must satisfy 0 <= min_size <= max_size <= 100000")
        if kind == "string":
            alphabet = d.get("alphabet")
            if alphabet is not None and (type(alphabet) is not str or (not alphabet and hi)):
                raise Unsupported("string alphabet must be nonempty when nonempty strings are admitted")
        else:
            validate_domain(d["items"])
    elif kind == "object":
        if not isinstance(d.get("properties"), dict):
            raise Unsupported("object domain requires properties")
        for child in d["properties"].values():
            validate_domain(child)
    elif kind == "enum":
        if not isinstance(d.get("values"), list) or not d["values"]:
            raise Unsupported("enum requires nonempty values")
        for v in d["values"]:
            encode(decode(v))
    elif kind not in ("boolean", "null"):
        raise Unsupported("unsupported domain type: " + str(kind))


def admits(d, value):
    kind = d["type"]
    if kind == "integer":
        lo, hi = integer_bound(d, "min"), integer_bound(d, "max")
        return type(value) is int and (lo is None or value >= lo) and (hi is None or value <= hi)
    if kind == "string":
        return type(value) is str and d.get("min_size", 0) <= len(value) <= d.get("max_size", 32) and ("alphabet" not in d or all(c in d["alphabet"] for c in value))
    if kind == "array":
        return type(value) is list and d.get("min_size", 0) <= len(value) <= d.get("max_size", 32) and all(admits(d["items"], v) for v in value)
    if kind == "object":
        return type(value) is dict and value.keys() == d["properties"].keys() and all(admits(child, value[key]) for key, child in d["properties"].items())
    if kind == "enum":
        return any(equal(value, decode(v)) for v in d["values"])
    return value is None if kind == "null" else type(value) is bool


def samples(d, rng, index):
    kind = d["type"]
    if kind == "integer":
        lo, hi = integer_bound(d, "min"), integer_bound(d, "max")
        boundaries = [0, 1, -1, lo, hi, 2**64, -(2**64)]
        boundaries = [v for v in boundaries if v is not None and admits(d, v)]
        if index < len(boundaries):
            return boundaries[index]
        bits = rng.randrange(0, 1025)
        if lo is not None and hi is None:
            return lo + rng.getrandbits(bits)
        if hi is not None and lo is None:
            return hi - rng.getrandbits(bits)
        return rng.randint(lo if lo is not None else -(1 << bits), hi if hi is not None else (1 << bits))
    if kind == "enum":
        return decode(d["values"][index % len(d["values"])])
    if kind == "boolean":
        return bool(index % 2)
    if kind == "null":
        return None
    if kind == "object":
        return {k: samples(child, rng, index) for k, child in d["properties"].items()}
    lo, hi = d.get("min_size", 0), d.get("max_size", 32)
    size = [lo, hi][index] if index < 2 else rng.randint(lo, hi)
    if kind == "array":
        return [samples(d["items"], rng, index + j) for j in range(size)]
    alphabet = d.get("alphabet", "abcdefghijklmnopqrstuvwxyz0123456789-+ ")
    return "".join(rng.choice(alphabet) for _ in range(size))


def strategy(d, st):
    kind = d["type"]
    if kind == "integer":
        return st.integers(min_value=integer_bound(d, "min"), max_value=integer_bound(d, "max"))
    if kind == "enum":
        return st.sampled_from([decode(v) for v in d["values"]])
    if kind == "boolean":
        return st.booleans()
    if kind == "null":
        return st.none()
    if kind == "object":
        return st.fixed_dictionaries({k: strategy(v, st) for k, v in d["properties"].items()})
    sizes = dict(min_size=d.get("min_size", 0), max_size=d.get("max_size", 32))
    return st.lists(strategy(d["items"], st), **sizes) if kind == "array" else st.text(alphabet=d.get("alphabet", st.characters(blacklist_categories=("Cs",))), **sizes)


def smaller(domain, value):
    kind = domain["type"]
    if kind == "integer":
        for candidate in (0, integer_bound(domain, "min"), integer_bound(domain, "max"), value // 2, value - (1 if value > 0 else -1)):
            if candidate is not None and abs(candidate) < abs(value) and admits(domain, candidate):
                yield candidate
    elif kind in ("string", "array"):
        minimum = domain.get("min_size", 0)
        for size in (minimum, len(value) // 2, len(value) - 1):
            if minimum <= size < len(value):
                yield value[:size]
        if kind == "array":
            for i, child in enumerate(value):
                for replacement in smaller(domain["items"], child):
                    yield value[:i] + [replacement] + value[i + 1:]
    elif kind == "object":
        for key, child in value.items():
            for replacement in smaller(domain["properties"][key], child):
                yield dict(value, **{key: replacement})


def native_integer(domain, magnitude, negative):
    lo, hi = integer_bound(domain, "min"), integer_bound(domain, "max")
    if lo is not None and lo > 0:
        value = lo + magnitude
    elif hi is not None and hi < 0:
        value = hi - magnitude
    else:
        value = -magnitude if negative else magnitude
    if lo is not None and hi is not None and not lo <= value <= hi:
        return lo + (value - lo) % (hi - lo + 1)
    if lo is not None and value < lo:
        return lo + (lo - value)
    if hi is not None and value > hi:
        return hi - (value - hi)
    return value


def dotted(root, path):
    if not isinstance(path, str) or not path or any(not part.isidentifier() or part.startswith("_") for part in path.split(".")):
        raise Unsupported("callable path must contain public dotted identifiers")
    for part in path.split("."):
        root = getattr(root, part)
    if not callable(root):
        raise Unsupported("contract path is not callable: " + path)
    return root


class Module:
    def __init__(self, root, path, label, instrument=None, source_override=None):
        self.root = os.path.realpath(root)
        self.path = os.path.realpath(os.path.join(root, path))
        if os.path.commonpath([self.root, self.path]) != self.root:
            raise Unsupported("source escapes owned workspace")
        self.label = label
        self.modules = {}
        self.instrument = instrument
        self.instrumented_codes = {}
        self.source_override = source_override
        self.module = None
        self.provided_names = set()
        for directory in {self.root, os.path.dirname(self.path)}:
            with os.scandir(directory) as entries:
                for entry in entries:
                    name = entry.name[:-3] if entry.is_file() and entry.name.endswith(".py") else entry.name if entry.is_dir() else ""
                    if name.isidentifier():
                        self.provided_names.add(name)

    def owns_module(self, module):
        file = getattr(module, "__file__", None)
        paths = ([file] if file else []) + list(getattr(module, "__path__", ()) or ())
        return any(os.path.realpath(path) == self.root or os.path.realpath(path).startswith(self.root + os.sep) for path in paths)

    @contextlib.contextmanager
    def activate(self):
        prior_path, prior_cwd = sys.path[:], os.getcwd()
        displaced = {}
        # Each tree owns its import cache, including dependencies with identical names.
        for name, module in list(sys.modules.items()):
            if name in self.modules or name.partition(".")[0] in self.provided_names or self.owns_module(module):
                displaced[name] = sys.modules.pop(name)
        for name, module in self.modules.items():
            if name in sys.modules:
                displaced[name] = sys.modules[name]
            sys.modules[name] = module
        before = set(sys.modules)
        sys.path.insert(0, os.path.dirname(self.path))
        sys.path.insert(0, self.root)
        os.chdir(self.root)
        try:
            yield
        finally:
            for name in set(sys.modules) - before | set(self.modules):
                module = sys.modules.get(name)
                if name in self.modules or self.owns_module(module):
                    self.modules[name] = sys.modules.pop(name)
            sys.modules.update(displaced)
            sys.path[:] = prior_path
            os.chdir(prior_cwd)

    def load(self):
        with self.activate():
            relative = os.path.relpath(self.path, self.root)
            parts = relative[:-3].split(os.sep)
            if parts[-1] == "__init__":
                parts.pop()
            # A real package name preserves relative imports; each tree's cache is swapped.
            name = ".".join(parts) if parts and all(p.isidentifier() for p in parts) else "cj_contract_" + self.label
            spec = importlib.util.spec_from_file_location(name, self.path)
            if spec is None or spec.loader is None:
                raise Unsupported("unable to import target")
            self.module = importlib.util.module_from_spec(spec)
            sys.modules[name] = self.module
            if self.source_override is not None:
                exec(compile(self.source_override, self.path, "exec"), self.module.__dict__)
            else:
                spec.loader.exec_module(self.module)

    def prepare(self):
        # Every case starts from the same source/module state, including exported
        # singleton configuration. This makes shrinking and one-case replay agree.
        self.modules.clear()
        self.load()
        count = 0
        if self.instrument:
            seen = set()
            def instrument(value):
                nonlocal count
                if id(value) in seen:
                    return
                seen.add(id(value))
                if isinstance(value, (staticmethod, classmethod)):
                    instrument(value.__func__)
                elif isinstance(value, property):
                    for function in (value.fget, value.fset, value.fdel):
                        if function is not None:
                            instrument(function)
                elif inspect.isfunction(value):
                    if os.path.realpath(value.__code__.co_filename).startswith(self.root + os.sep):
                        key = marshal.dumps(value.__code__)
                        if key not in self.instrumented_codes:
                            self.instrument.instrument_func(value)
                            self.instrumented_codes[key] = value.__code__
                        else:
                            value.__code__ = self.instrumented_codes[key]
                        count += 1
                elif inspect.isclass(value) and value.__module__ in self.modules:
                    for child in vars(value).values():
                        instrument(child)
            for module in self.modules.values():
                for value in vars(module).values():
                    instrument(value)
        return count

    def bind(self, entry, path=None):
        root = self.module
        recipe = entry.get("constructor")
        if recipe:
            root = dotted(root, recipe["path"])(*decode(recipe.get("args", [])), **decode(recipe.get("kwargs", {})))
        return dotted(root, path or entry["path"])

    def invoke(self, entry, args, path=None, evidence=None, allow_unencodable_return=False, raised_out=None):
        with self.activate():
            function = self.bind(entry, path)
            if evidence is not None:
                unwrapped = inspect.unwrap(getattr(function, "__func__", function))
                code = getattr(unwrapped, "__code__", None)
                evidence["firstlineno"] = code.co_firstlineno if code else None
                evidence["defined_in_target"] = bool(code and os.path.realpath(code.co_filename) == self.path)
            try:
                inspect.signature(function).bind(*args)
            except TypeError as error:
                raise Unsupported("arguments do not bind to reviewed callable: " + str(error))
            except ValueError:
                raise Unsupported("callable has no inspectable signature")
            try:
                value = function(*args)
                try:
                    encoded = encode(value)
                except Unsupported:
                    if not allow_unencodable_return:
                        raise
                    encoded = "<" + type(value).__qualname__ + ": " + repr(value)[:200] + ">"
                return {"value": encoded}
            except Unsupported:
                raise
            except (Exception, SystemExit) as error:
                if raised_out is not None:
                    raised_out["error"] = error
                return {"error": {"type": type(error).__qualname__, "message": str(error)}}


def draft(payload):
    tree = ast.parse(payload["source"])
    entries = {}
    constructors = {}
    for node in tree.body:
        if isinstance(node, (ast.Assign, ast.AnnAssign)) and isinstance(node.value, ast.Call) and isinstance(node.value.func, ast.Name):
            targets = node.targets if isinstance(node, ast.Assign) else [node.target]
            for target in targets:
                if isinstance(target, ast.Name) and not target.id.startswith("_"):
                    constructors[target.id] = {"class_path": node.value.func.id, "source_expression": ast.unparse(node.value)}
    def entry(path, node, recipe=False):
        args = node.args.posonlyargs + node.args.args
        if args and args[0].arg in ("self", "cls"):
            args = args[1:]
        entries[path] = {"path": path, "parameters": [a.arg for a in args], "domains": [], "examples": [], "oracle": {"kind": "examples"}, "review_notes": ["Select admitted domains and review each expectation before setting approved=true."]}
        if recipe:
            entries[path]["review_notes"].append("An explicit constructor recipe is required unless this is an exported instance path.")
    for node in tree.body:
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef)) and not node.name.startswith("_"):
            entry(node.name, node)
        if isinstance(node, ast.ClassDef):
            for method in node.body:
                if isinstance(method, (ast.FunctionDef, ast.AsyncFunctionDef)) and not method.name.startswith("_"):
                    instances = [name for name, context in constructors.items() if context["class_path"] == node.name]
                    for name in instances or [node.name]:
                        entry(name + "." + method.name, method, not instances)
                        if name in constructors:
                            entries[name + "." + method.name]["constructor_context"] = constructors[name]
    docs = [ast.get_docstring(n) for n in ast.walk(tree) if isinstance(n, (ast.Module, ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef))]
    for doc in filter(None, docs):
        for example in doctest.DocTestParser().get_examples(doc):
            try:
                expression = ast.parse(example.source, mode="eval").body
                if not isinstance(expression, ast.Call) or expression.keywords:
                    continue
                path = ast.unparse(expression.func)
                if path not in entries:
                    continue
                args = [ast.literal_eval(a) for a in expression.args]
                wanted = example.want.strip()
                if wanted.startswith("Traceback"):
                    last = wanted.splitlines()[-1]
                    kind, _, message = last.partition(": ")
                    expected = {"error": {"type": kind, "message": message}}
                else:
                    expected = {"value": encode(ast.literal_eval(wanted))}
                entries[path]["examples"].append({"args": encode(args), "expected": expected})
            except (SyntaxError, ValueError, TypeError, Unsupported):
                continue
    for item in entries.values():
        examples = item["examples"]
        if examples and len({len(e["args"]) for e in examples}) == 1:
            item["domains"] = [{"type": "enum", "values": list({json.dumps(e["args"][i], sort_keys=True): e["args"][i] for e in examples}.values())} for i in range(len(examples[0]["args"]))]
    return {"schema_version": 1, "approved": False, "source_sha256": hashlib.sha256(payload["source"].encode()).hexdigest(), "callables": list(entries.values())}


def run(payload):
    result = {"schema_version": 1, "verdict": "inconclusive", "calls": 0, "admitted_calls": 0, "rejected_calls": 0, "surfaces": [], "failure": None, "seed": payload["seed"], "max_calls": payload["max_calls"], "engine": {"requested": payload["engine"], "version": None, "interpreter": sys.executable, "python_version": platform.python_version()}, "oracle": "reviewed_explicit", "confidence": "contract_backed"}
    result["completed_invocations"] = 0
    failure = None
    native_contract_failure_emitted = False
    if payload["engine"] == "atheris":
        result["requested_seed"] = payload["seed"]
        result["seed"] = payload["seed"] % (2**32) or 1
    result["engine"]["search_started"] = False
    result["lifecycle"] = "fresh_module_per_case; explicit constructors create fresh instances per invocation"
    result["phase"] = "contract_validation"
    def emit():
        result["evaluated_oracles"] = sum(s["evaluated_oracles"] for s in result["surfaces"])
        print(PREFIX + json.dumps(result, ensure_ascii=True, sort_keys=True), flush=True)
    try:
        contract = payload["contract"]
        if contract.get("schema_version") != 1 or contract.get("approved") is not True:
            raise Unsupported("contract schema_version=1 and explicit approved=true review are required")
        entries = contract.get("callables")
        if not isinstance(entries, list) or not entries:
            raise Unsupported("contract must contain at least one callable")
        engine = payload["engine"]
        atheris = None
        result["phase"] = "engine_availability"
        if engine == "hypothesis":
            with runtime_import_context():
                import hypothesis
                result["engine"]["version"] = hypothesis.__version__
        elif engine == "atheris":
            with runtime_import_context():
                import atheris
                import importlib.metadata
                result["engine"]["version"] = importlib.metadata.version("atheris")
        elif engine == "deterministic":
            result["engine"]["version"] = "cj-contract-v1"
        else:
            raise Unsupported("unsupported contract engine: " + engine)
        paths = [item["path"] for item in entries]
        if len(paths) != len(set(paths)):
            raise Unsupported("duplicate callable paths are ambiguous; use separate reviewed contracts for different constructor profiles")
        for item in entries:
            dotted(type("PathCheck", (), {item["path"].split(".")[0]: lambda: None})(), item["path"].split(".")[0])
            for domain in item["domains"]:
                validate_domain(domain)
            oracle = item["oracle"]
            if oracle.get("kind") not in ("examples", "differential", "round_trip", "equals", "predicate", "must_raise"):
                raise Unsupported("unsupported explicit oracle kind")
            allowed_oracle = {"examples": {"kind"}, "differential": {"kind"}, "equals": {"kind", "value"}, "round_trip": {"kind", "inverse", "argument"}, "predicate": {"kind", "path"}, "must_raise": {"kind", "exception_types", "match"}}
            if set(oracle) - allowed_oracle[oracle["kind"]]:
                raise Unsupported("unknown oracle constraint")
            if oracle["kind"] == "must_raise":
                validate_must_raise_spec(oracle)
            if oracle["kind"] == "differential" and not payload.get("base"):
                raise Unsupported("differential oracle requires --base-file and --base-project-dir")
            if oracle["kind"] == "examples" and not item.get("examples"):
                raise Unsupported("example oracle requires reviewed examples")
            examples_list = item.get("examples", [])
            if not isinstance(examples_list, list):
                raise Unsupported("callable examples must be a list")
            for example in examples_list:
                if not isinstance(example, dict) or not isinstance(example.get("args"), list):
                    raise Unsupported("each example must be an object with an args list")
                if "expected" not in example:
                    if oracle["kind"] != "must_raise":
                        raise Unsupported("example requires expected outcome")
                else:
                    exp = example["expected"]
                    if isinstance(exp, dict) and "raises" in exp:
                        if set(exp) != {"raises"}:
                            raise Unsupported("unknown keys alongside raises expectation")
                        raises_spec = exp["raises"]
                        if not isinstance(raises_spec, dict) or set(raises_spec) - {"exception_types", "match"}:
                            raise Unsupported("unknown raises expectation constraint")
                        validate_must_raise_spec(raises_spec)
            result["surfaces"].append({"path": item["path"], "calls": 0, "completed_invocations": 0, "evaluated_oracles": 0, "verdict": "unreached", "firstlineno": None, "defined_in_target": False})
        candidate_root = os.path.dirname(os.path.realpath(__file__)) if payload.get("candidate_root_from_artifact") else os.getcwd()
        target = Module(candidate_root, payload["target"], "candidate", atheris, payload.get("source_override"))
        base = None
        if payload.get("base"):
            base = Module(payload["base"]["root"], payload["base"]["path"], "reference")
        rng = random.Random(payload["seed"])
        failure = None
        def evaluate(index, args, example=None):
            nonlocal failure
            item, surface = entries[index], result["surfaces"][index]
            if len(args) != len(item["domains"]) or not all(admits(d, v) for d, v in zip(item["domains"], args)):
                result["rejected_calls"] += 1
                return False
            if result["calls"] >= payload["max_calls"]:
                raise Budget()
            oracle = item["oracle"]
            kind = oracle["kind"]
            if example is None:
                example = next((e for e in item.get("examples", []) if equal(decode(e["args"]), args)), None)
            if kind == "examples" and example is None:
                result["rejected_calls"] += 1
                return False
            # This private wire snapshot is never passed to project code.
            # Candidate, reference and property oracles receive independent
            # decoded objects, even when the callable mutates its arguments.
            admitted_snapshot = encode(args)
            result["calls"] += 1
            result["admitted_calls"] += 1
            surface["calls"] += 1
            result["phase"] = "candidate_load"
            instrumented = target.prepare()
            if atheris:
                if not instrumented:
                    raise Unsupported("Atheris target has no instrumentable owned Python functions")
                result["engine"]["target_instrumentation"] = "atheris.instrument_func_owned_tree_cached"
                result["engine"]["instrumented_target_functions"] = instrumented
            if base:
                result["phase"] = "reference_load"
                base.prepare()
            must_raise_spec = None
            if example is not None:
                if "expected" not in example and kind == "must_raise":
                    must_raise_spec = oracle
                elif isinstance(example.get("expected"), dict) and "raises" in example["expected"]:
                    must_raise_spec = example["expected"]["raises"]
            elif kind == "must_raise":
                must_raise_spec = oracle
            raised_box = {}
            result["phase"] = "candidate_binding_and_call"
            actual = target.invoke(item, decode(admitted_snapshot), evidence=surface, allow_unencodable_return=(must_raise_spec is not None), raised_out=raised_box)
            result["completed_invocations"] += 1
            surface["completed_invocations"] += 1
            result["phase"] = "oracle_evaluation"
            failure_reason = None
            failure_oracle = kind
            if must_raise_spec is not None:
                matches, expected, failure_reason = evaluate_must_raise(raised_box.get("error"), must_raise_spec)
                failure_oracle = "must_raise"
            else:
                if example is not None:
                    expected = example["expected"]
                elif kind == "differential":
                    expected = base.invoke(item, decode(admitted_snapshot))
                elif kind == "equals":
                    expected = {"value": encode(decode(oracle["value"]))}
                elif kind == "round_trip":
                    if "error" in actual:
                        expected = {"value": admitted_snapshot[oracle.get("argument", 0)]}
                    else:
                        intermediate = decode(actual["value"])
                        actual = target.invoke(item, [intermediate], oracle["inverse"])
                        expected = {"value": admitted_snapshot[oracle.get("argument", 0)]}
                else:
                    if "error" in actual:
                        expected = {"value": True}
                    else:
                        actual = target.invoke(item, decode(admitted_snapshot) + [decode(actual["value"])], oracle["path"])
                        expected = {"value": True}
                matches = equal(actual, expected)
            result["phase"] = "completed_oracle"
            surface["evaluated_oracles"] += 1
            if not matches or surface["verdict"] != "failed":
                surface["verdict"] = "checked" if matches else "failed"
            if not matches:
                failure = {"path": item["path"], "args": admitted_snapshot, "expected": expected, "actual": actual, "oracle": failure_oracle, "admission": "in_domain", "confidence": "contract_backed", "minimized": False}
                if failure_reason is not None:
                    failure["reason"] = failure_reason
            return not matches
        def minimize():
            nonlocal failure
            if not failure:
                return
            index = next(i for i, e in enumerate(entries) if e["path"] == failure["path"])
            args = decode(failure["args"])
            changed = True
            while changed:
                changed = False
                for position, domain in enumerate(entries[index]["domains"]):
                    for replacement in smaller(domain, args[position]):
                        proposed = args[:position] + [replacement] + args[position + 1:]
                        if evaluate(index, proposed):
                            args, changed = proposed, True
                            break
                    if changed:
                        break
            failure["minimized"] = True
            failure["minimizer"] = "domain_preserving_local_reduction"
        replay = payload.get("replay")
        if replay is not None:
            index = next((i for i, e in enumerate(entries) if e["path"] == replay["path"]), None)
            if index is None:
                raise Unsupported("replay callable not present in contract")
            evaluate(index, decode(replay["args"]))
        else:
            for i, item in enumerate(entries):
                for example in item.get("examples", []):
                    if evaluate(i, decode(example["args"]), example):
                        break
                if failure:
                    break
            if not failure and engine == "deterministic":
                result["engine"]["search_started"] = True
                for n in range(payload["max_calls"]):
                    i = n % len(entries)
                    args = [samples(d, rng, n // len(entries)) for d in entries[i]["domains"]]
                    if evaluate(i, args):
                        break
            elif not failure and engine == "hypothesis":
                result["engine"]["search_started"] = True
                from hypothesis import find, settings, Phase, HealthCheck
                from hypothesis import strategies as st
                from hypothesis.errors import NoSuchExample
                union = st.one_of([st.tuples(st.just(i), st.tuples(*(strategy(d, st) for d in item["domains"])).map(list)) for i, item in enumerate(entries)])
                try:
                    witness = find(union, lambda case: evaluate(*case), settings=settings(max_examples=payload["max_calls"], database=None, deadline=None, phases=(Phase.generate, Phase.shrink), suppress_health_check=list(HealthCheck)), random=rng)
                    evaluate(*witness)
                    failure["minimized"] = True
                    failure["minimizer"] = "hypothesis.find"
                except NoSuchExample:
                    pass
            elif not failure and engine == "atheris":
                result["engine"]["search_started"] = True
                # Bytecode of the imported target is instrumented, not only this adapter.
                native_units = 0
                def callback(data):
                    nonlocal failure, native_units, native_contract_failure_emitted
                    native_units += 1
                    result["engine"]["native_units"] = native_units
                    if result["calls"] >= payload["max_calls"] or native_units > payload["max_calls"]:
                        result["verdict"] = "pass" if all(s["evaluated_oracles"] for s in result["surfaces"]) else "inconclusive"
                        emit()
                        os._exit(0)
                    provider = atheris.FuzzedDataProvider(data)
                    i = provider.ConsumeIntInRange(0, len(entries) - 1)
                    def consume(d):
                        kind = d["type"]
                        if kind == "integer":
                            negative = provider.ConsumeBool()
                            magnitude = int.from_bytes(provider.ConsumeBytes(128), "big")
                            return native_integer(d, magnitude, negative)
                        if kind == "enum":
                            return decode(provider.PickValueInList(d["values"]))
                        if kind == "boolean":
                            return provider.ConsumeBool()
                        if kind == "null":
                            return None
                        if kind == "object":
                            return {k: consume(v) for k, v in d["properties"].items()}
                        size = provider.ConsumeIntInRange(d.get("min_size", 0), d.get("max_size", 32))
                        if kind == "array":
                            return [consume(d["items"]) for _ in range(size)]
                        if "alphabet" in d:
                            return "".join(provider.PickValueInList(list(d["alphabet"])) for _ in range(size))
                        return provider.ConsumeUnicodeNoSurrogates(size).ljust(d.get("min_size", 0), "a")
                    try:
                        if evaluate(i, [consume(d) for d in entries[i]["domains"]]):
                            minimize()
                            result["failure"], result["verdict"] = failure, "fail"
                            native_contract_failure_emitted = True
                            emit()
                            raise AssertionError("reviewed contract mismatch")
                    except Budget:
                        result["failure"] = failure
                        result["verdict"] = "fail" if failure else "pass" if all(s["evaluated_oracles"] for s in result["surfaces"]) else "inconclusive"
                        result["budget_exhausted"] = True
                        emit()
                        os._exit(0)
                    except Unsupported as error:
                        result["reason"], result["verdict"] = str(error), "inconclusive"
                        emit()
                        os._exit(0)
                result["phase"] = "candidate_load"
                instrumented = target.prepare()
                if not instrumented:
                    raise Unsupported("Atheris target has no instrumentable owned Python functions")
                result["engine"]["target_instrumentation"] = "atheris.instrument_func_owned_tree_cached"
                result["engine"]["instrumented_target_functions"] = instrumented
                atheris.instrument_func(callback)
                result["engine"]["coverage_registered_before_setup"] = True
                atheris.Setup(["court-jester-contract", "-atheris_runs=" + str(payload["max_calls"] + 2), "-seed=" + str(result["seed"]), "-max_len=4096", "-artifact_prefix=" + os.getcwd() + os.sep], callback, enable_python_coverage=True)
                atheris.Fuzz()
        if failure and engine != "hypothesis" and replay is None:
            minimize()
        result["failure"] = failure
        result["verdict"] = "fail" if failure else "pass" if all(s["evaluated_oracles"] for s in result["surfaces"]) else "inconclusive"
    except Budget:
        result["failure"] = failure
        result["verdict"] = "fail" if failure else "pass" if all(s["evaluated_oracles"] for s in result["surfaces"]) else "inconclusive"
        result["budget_exhausted"] = True
    except SystemExit as error:
        if native_contract_failure_emitted and failure is not None:
            result["failure"], result["verdict"] = failure, "fail"
            result["engine"]["termination"] = "native_contract_failure"
        else:
            result["reason"], result["verdict"] = "runtime exited before a verified contract result: " + str(error), "inconclusive"
    except Exception as error:
        result["reason"] = type(error).__name__ + ": " + str(error)
        result["verdict"] = "inconclusive"
    emit()


def main(payload):
    if payload["mode"] == "init":
        try:
            print(PREFIX + json.dumps({"draft": draft(payload)}), flush=True)
        except Exception as error:
            print(PREFIX + json.dumps({"verdict": "inconclusive", "reason": str(error)}), flush=True)
    else:
        run(payload)
