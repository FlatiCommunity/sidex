#!/usr/bin/env python3
"""Compare release benchmarks against the same harness on a Git baseline."""
import argparse
import ctypes
import json
import os
from pathlib import Path
import re
import shutil
import signal
import statistics
import subprocess
import sys
import tempfile
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
MIB = 1024 * 1024
# Initial conservative ceilings, to be tightened with repeated platform measurements.
# Each entry is (maximum milliseconds, minimum meaningful delta in milliseconds).
BUDGETS = {
    "buffer/load/100000-lines": (100, 0.1),
    "buffer/batch-edits/1000-of-100000-lines": (150, 0.1),
    "search/literal/5000-matches": (40, 0.05),
    "search/regex/5000-captures": (100, 0.1),
    "search/buffer/5000-positioned-matches": (250, 0.1),
    "diff/sparse/10000-lines": (500, 0.2),
    "chunk/rust": (5000, 10),
    "chunk/go": (10000, 20),
    "index/128-files": (1000, 1),
    "bm25/rare-symbol": (0.2, 0.001),
    "bm25/remove-file/2048-chunks": (500, 0.1),
    "bm25/add-file/16-chunks": (5, 0.01),
    "buffer/load/1000000-lines": (1000, 1),
    "buffer/batch-edits/1000-of-1000000-lines": (500, 0.5),
    "diff/sparse/100000-lines": (5000, 5),
    "diff/dense/4096-lines": (5000, 5),
    "index/1024-files": (5000, 5),
    "index/10000-files": (30000, 50),
}
for count in (1000, 10000, 100000):
    BUDGETS[f"search/literal/{count}-matches"] = (max(40, count / 100), 0.1)
    BUDGETS[f"search/regex/{count}-captures"] = (max(100, count / 20), 0.2)
    BUDGETS[f"search/buffer/{count}-positioned-matches"] = (max(250, count / 20), 0.5)
for count in (10000, 50000):
    BUDGETS[f"bm25/remove-file/{count}-chunks"] = (5000, 0.5)
    BUDGETS[f"bm25/add-file/16-of-{count}-chunks"] = (50, 0.05)
for count in (1024, 10000):
    BUDGETS[f"bm25/rare-symbol/{count}-files"] = (1, 0.005)
SUITES = {
    "editor_bench": ("sidex-text", 512, {
        "bench_large_unicode_buffer_load": ["buffer/load/100000-lines"],
        "bench_batch_edits_preserve_snapshot": ["buffer/batch-edits/1000-of-100000-lines"],
        "bench_unicode_literal_and_regex_search": [
            "search/literal/5000-matches", "search/regex/5000-captures",
            "search/buffer/5000-positioned-matches",
        ],
        "bench_sparse_line_diff": ["diff/sparse/10000-lines"],
    }),
    "real_bench": ("sidex-context", 768, {
        "bench_chunk_sidex_agent_crate": ["chunk/rust"],
        "bench_chunk_go_server": ["chunk/go"],
        "bench_index_and_search_generated_workspace": ["index/128-files", "bm25/rare-symbol"],
        "bench_bm25_replace_file": ["bm25/remove-file/2048-chunks", "bm25/add-file/16-chunks"],
    }),
}
EXTENDED = {
    "editor_bench": (768, {
        "bench_extended_million_line_buffer": ["buffer/load/1000000-lines", "buffer/batch-edits/1000-of-1000000-lines"],
        "bench_extended_search_10k_100k_1m": [
            metric for count in (1000, 10000, 100000) for metric in (
                f"search/literal/{count}-matches", f"search/regex/{count}-captures",
                f"search/buffer/{count}-positioned-matches",
            )
        ],
        "bench_extended_diff_100k": ["diff/sparse/100000-lines", "diff/dense/4096-lines"],
    }),
    "real_bench": (1024, {
        "bench_extended_index_1024_10000": [metric for count in (1024, 10000) for metric in (f"index/{count}-files", f"bm25/rare-symbol/{count}-files")],
        "bench_extended_bm25_10k_50k": [metric for count in (10000, 50000) for metric in (f"bm25/remove-file/{count}-chunks", f"bm25/add-file/16-of-{count}-chunks")],
    }),
}
DURATION = r"([0-9]+(?:\.[0-9]+)?)(ns|[µμ]s|us|ms|s)"


def milliseconds(value, unit):
    return float(value) * {"ns": 0.000001, "µs": 0.001, "μs": 0.001, "us": 0.001, "ms": 1, "s": 1000}[unit]


def parse_metrics(output, expected, require_p95=False):
    measured = {}
    for match in re.finditer(r"([a-z0-9/-]+): median=" + DURATION, output):
        name, value, unit = match.groups()
        if name in measured:
            raise ValueError(f"duplicate metric {name}")
        measured[name] = milliseconds(value, unit)
    if expected in (["chunk/rust"], ["chunk/go"]):
        match = re.search(r"Time:\s+" + DURATION, output)
        if match:
            measured[expected[0]] = milliseconds(*match.groups())
    if set(measured) != set(expected) or any(value <= 0 for value in measured.values()):
        raise ValueError(f"expected {expected}, got {measured}")
    if require_p95:
        tails = {}
        for match in re.finditer(r"([a-z0-9/-]+): median=" + DURATION + r", p95=" + DURATION + r",.*?samples=(\d+)", output):
            name, _, _, value, unit, count = match.groups()
            if name in tails or int(count) < 31:
                raise ValueError(f"invalid p95 sample series for {name}")
            tails[name] = milliseconds(value, unit)
        if set(tails) != set(expected) or any(value < measured[name] for name, value in tails.items()):
            raise ValueError(f"missing or invalid p95 metrics: {tails}")
        measured.update({name + "/p95": value for name, value in tails.items()})
    return measured


def compare(before, after, ceiling, floor, warn_ratio=1.10, fail_ratio=1.20):
    # Both absolute and relative limits apply. Noise floor prevents a tiny
    # sub-microsecond difference from causing a spurious relative failure.
    if after > ceiling:
        return "FAIL"
    delta = after - before
    if delta > floor and after > before * fail_ratio:
        return "FAIL"
    if delta > floor and after > before * warn_ratio:
        return "WARN"
    return "PASS"


def checked(command, **kwargs):
    return subprocess.run(command, check=True, **kwargs)


def compile_benchmarks(source, destination, target, jobs):
    command = ["cargo", "test", "--release", "--no-run", "--locked", "--jobs", str(jobs),
               "--target-dir", str(target), "--message-format=json"]
    for suite, (package, _, _) in SUITES.items():
        command += ["-p", package, "--test", suite]
    result = checked(command, cwd=source, stdout=subprocess.PIPE, text=True, encoding="utf-8", timeout=1800)
    executables = {}
    for line in result.stdout.splitlines():
        try:
            item = json.loads(line)
        except json.JSONDecodeError:
            continue
        if item.get("reason") == "compiler-artifact" and item.get("executable"):
            name = item["target"]["name"]
            if name in SUITES and "test" in item["target"]["kind"]:
                executable = Path(item["executable"])
                path = destination / (name + executable.suffix)
                shutil.copy2(executable, path)
                executables[name] = path
    if set(executables) != set(SUITES):
        raise RuntimeError(f"missing release benchmark binaries: {executables.keys()}")
    return executables


def windows_peak(proc):
    from ctypes import wintypes

    class Counters(ctypes.Structure):
        _fields_ = [
            ("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD),
            *[(name, ctypes.c_size_t) for name in (
                "PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage",
                "QuotaPagedPoolUsage", "QuotaPeakNonPagedPoolUsage",
                "QuotaNonPagedPoolUsage", "PagefileUsage", "PeakPagefileUsage",
            )],
        ]

    counters = Counters()
    counters.cb = ctypes.sizeof(counters)
    get = ctypes.WinDLL("psapi", use_last_error=True).GetProcessMemoryInfo
    get.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters), wintypes.DWORD]
    get.restype = wintypes.BOOL
    if get(wintypes.HANDLE(int(proc._handle)), ctypes.byref(counters), counters.cb):
        return counters.PeakWorkingSetSize
    return 0


def run_test(executable, test, expected, memory_limit, timeout, temp):
    output_path = temp / "benchmark-output.txt"
    memory_path = temp / "benchmark-memory.txt"
    extended = test.startswith("bench_extended_")
    env = {**os.environ, "SIDEX_BENCH_FIXTURE_ROOT": str(ROOT), "SIDEX_BENCH_SAMPLES": "5" if extended else "31"}
    command = [str(executable), "--exact", test, "--nocapture", "--test-threads=1"]
    if extended:
        command.append("--ignored")
    windows = sys.platform == "win32"
    child_options = {}
    if not windows:
        if sys.platform != "linux":
            raise RuntimeError("peak-memory gate currently supports Windows and Linux")
        command = ["/usr/bin/time", "-f", "%M", "-o", str(memory_path), *command]
        import resource

        def emergency_address_space_limit():
            cap = memory_limit * MIB * 2
            resource.setrlimit(resource.RLIMIT_AS, (cap, cap))

        child_options["preexec_fn"] = emergency_address_space_limit
    peak = 0
    with output_path.open("wb") as output:
        proc = subprocess.Popen(command, cwd=ROOT, env=env, stdout=output,
                                stderr=subprocess.STDOUT, start_new_session=not windows, **child_options)
        started = time.monotonic()
        try:
            while True:
                if windows:
                    peak = max(peak, windows_peak(proc))
                    if peak > memory_limit * MIB * 2:
                        raise RuntimeError(f"{test} exceeded the emergency memory ceiling")
                if proc.poll() is not None:
                    break
                if time.monotonic() - started > timeout:
                    raise TimeoutError(f"{test} exceeded {timeout}s")
                time.sleep(0.005 if windows else 0.02)
        finally:
            if proc.poll() is None:
                if windows:
                    proc.kill()
                else:
                    os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
    output = output_path.read_text(encoding="utf-8", errors="replace")
    if proc.returncode:
        raise RuntimeError(f"{test} failed ({proc.returncode}):\n{output}")
    if not windows:
        peak = int(memory_path.read_text().strip()) * 1024
    if peak <= 0:
        raise RuntimeError(f"peak memory unavailable for {test}")
    return parse_metrics(output, expected, require_p95=not extended and not test.startswith("bench_chunk_")), peak / MIB


def extract_baseline(revision, destination):
    # Include every workspace member and the Go chunking fixture, without
    # copying node_modules, target, user data or untracked worktree contents.
    archive = destination / "baseline.zip"
    checked(["git", "archive", "--format=zip", "-o", str(archive), revision,
             "Cargo.toml", "Cargo.lock", "crates", "src-tauri",
             "sidex-extension-sdk", "sidexai/sidex-server"], cwd=ROOT)
    source = destination / "baseline"
    with zipfile.ZipFile(archive) as zipped:
        zipped.extractall(source)
    # Both revisions execute the exact candidate harness. If it uses a new API
    # unavailable on the baseline, fail instead of comparing different workloads.
    for suite, (package, _, _) in SUITES.items():
        relative = Path("crates") / package / "tests" / f"{suite}.rs"
        shutil.copy2(ROOT / relative, source / relative)
    return source


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", required=True, help="Git revision to benchmark before the candidate")
    parser.add_argument("--runs", type=int, default=3, help="interleaved process runs per revision (minimum 3)")
    parser.add_argument("--jobs", type=int, default=2)
    parser.add_argument("--timeout", type=int, default=60, help="seconds per benchmark test process")
    parser.add_argument("--extended", action="store_true", help="include the large-input release profile")
    parser.add_argument("--extended-timeout", type=int, default=180)
    parser.add_argument("--target-dir", type=Path, default=ROOT / "target")
    args = parser.parse_args()
    if args.runs < 3 or args.jobs < 1 or args.timeout < 1 or args.extended_timeout < 1:
        parser.error("runs >= 3, jobs >= 1 and timeout >= 1 are required")
    revision = checked(["git", "rev-parse", "--verify", f"{args.baseline}^{{commit}}"],
                       cwd=ROOT, stdout=subprocess.PIPE, text=True).stdout.strip()
    target = args.target_dir.resolve()
    failed = False
    print(f"baseline={revision}; candidate working tree; runs={args.runs}; jobs={args.jobs}", flush=True)
    with tempfile.TemporaryDirectory(prefix="sidex-perf-") as directory:
        temp = Path(directory)
        baseline = extract_baseline(revision, temp)
        before_dir, after_dir = temp / "before", temp / "after"
        before_dir.mkdir()
        after_dir.mkdir()
        print("Building release baseline", flush=True)
        before = compile_benchmarks(baseline, before_dir, target, args.jobs)
        print("Building release candidate", flush=True)
        after = compile_benchmarks(ROOT, after_dir, target, args.jobs)
        workloads = [(suite, memory, tests, args.timeout) for suite, (_, memory, tests) in SUITES.items()]
        if args.extended:
            workloads += [(suite, memory, tests, args.extended_timeout) for suite, (memory, tests) in EXTENDED.items()]
        for suite, memory_limit, tests, timeout in workloads:
            for test, metrics in tests.items():
                tails = [] if test.startswith(("bench_chunk_", "bench_extended_")) else [name + "/p95" for name in metrics]
                names = metrics + tails + ["peak_mib"]
                samples = [{key: [] for key in names} for _ in range(2)]
                for run in range(args.runs):
                    order = (0, 1) if run % 2 == 0 else (1, 0)
                    for version in order:
                        values, peak = run_test((before, after)[version][suite], test, metrics,
                                                memory_limit, timeout, temp)
                        for name, value in values.items():
                            samples[version][name].append(value)
                        samples[version]["peak_mib"].append(peak)
                for name in names:
                    previous = statistics.median(samples[0][name])
                    current = statistics.median(samples[1][name])
                    memory = name == "peak_mib"
                    tail = name.endswith("/p95")
                    ceiling, floor = (memory_limit, 8) if memory else BUDGETS[name.removesuffix("/p95")]
                    if tail:
                        ceiling *= 2
                    status = compare(previous, current, ceiling, floor, 1.15 if tail else 1.10, 1.30 if tail else 1.20)
                    # Hard memory ceiling applies to every run, not only its median.
                    if memory and max(samples[1][name]) > ceiling:
                        status = "FAIL"
                    failed |= status == "FAIL"
                    unit = "MiB" if memory else "ms"
                    throughput = f"; fixed-work throughput {(previous / current - 1) * 100:+.1f}%" if not memory and not tail else ""
                    print(f"{status:4} {test}/{name}: {previous:.6g} -> {current:.6g} {unit} "
                          f"({(current / previous - 1) * 100:+.1f}%; ceiling={ceiling:g} {unit}{throughput})", flush=True)
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
