"""Combine Rust test and Python extension profiles for the production crates."""

import argparse
import importlib.util
import json
import subprocess
from collections import defaultdict
from pathlib import Path


def tool_directory():
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    version = subprocess.check_output(["rustc", "-vV"], text=True)
    host = next(line.split()[1] for line in version.splitlines() if line.startswith("host:"))
    return Path(sysroot, "lib", "rustlib", host, "bin")


def objects(build):
    executables = set()
    for line in build.read_text().splitlines():
        artifact = json.loads(line)
        if artifact.get("executable") and artifact["profile"]["test"]:
            executables.add(artifact["executable"])
    if not executables:
        raise SystemExit("No Rust test executables were built")
    native = importlib.util.find_spec("backteste_rs.backteste_rs")
    if native is None or not native.origin:
        raise SystemExit("The installed wheel has no native module")
    return [native.origin, *sorted(executables)]


def export(run, report, sources):
    tools = tool_directory()
    merged = run / "tests.profdata"
    subprocess.run(
        [tools / "llvm-profdata", "merge", "-sparse", *run.glob("test-*.profraw"), "-o", merged],
        check=True,
    )
    extension, *tests = objects(run / "binaries.jsonl")
    args = [extension, "-instr-profile", merged]
    for binary in tests:
        args.extend(["-object", binary])
    args.extend(["-sources", *sorted(sources)])
    llvm = tools / "llvm-cov"
    check = subprocess.run(
        [llvm, "report", "-dump", *args], stderr=subprocess.PIPE, text=True, check=True
    )
    for message in check.stderr.splitlines():
        if "mismatch" in message.lower():
            print("PROFILE", message)
    lcov = report / "workspace.lcov"
    with lcov.open("w") as stream:
        subprocess.run([llvm, "export", "-format=lcov", *args], stdout=stream, check=True)
    raw = subprocess.check_output([llvm, "export", *args])
    data = json.loads(raw)["data"][0]
    missed_functions(data["functions"], sources)
    for entry in data["files"]:
        if entry["summary"]["lines"]["covered"] != entry["summary"]["lines"]["count"]:
            print("SOURCE", entry["filename"], entry["summary"]["lines"])
    diagnose(data["functions"], sources)
    summary = {
        "totals": data["totals"],
        "files": {entry["filename"]: entry["summary"] for entry in data["files"]},
    }
    (report / "summary.json").write_text(json.dumps(summary, indent=2))
    return lcov, data["totals"]


def diagnose(functions, sources):
    groups = defaultdict(list)
    for f in functions:
        filename = Path(f["filenames"][0])
        if filename not in sources:
            continue
        start = tuple(f["regions"][0][:2])
        lines = defaultdict(int)
        for begin, col, end, stop, hits, idx, expansion, kind in f["regions"]:
            if kind == 0:
                for n in range(begin, end + 1):
                    lines[n] = max(lines[n], hits)
        gaps = [n for n, val in sorted(lines.items()) if not val]
        groups[filename, start].append((len(gaps), gaps, f["name"]))
    for (filename, start), summaries in sorted(groups.items()):
        best, gaps, name = min(summaries)
        if best:
            print("INSTANCE", filename.relative_to(Path.cwd()), *start, name[-44:], *gaps)
            options = {tuple(g): fn[-55:] for missing, g, fn in summaries if missing < best + 6}
            for option, symbol in sorted(options.items()):
                print("ALTERNATE", filename.name, *start, symbol, *option)

def missed_functions(functions, sources):
    # A generic definition can have multiple LLVM instantiations with one span.
    calls = defaultdict(int)
    symbols = {}
    for function in functions:
        start, column, end, _, _, file_id, *_ = function["regions"][0]
        path = Path(function["filenames"][file_id]).resolve()
        if path in sources:
            key = path, start, column, end
            calls[key] += function["count"]
            symbols[key] = function["name"]
    for (path, start, column, end), hits in sorted(calls.items()):
        if not hits:
            print("UNCALLED", path.relative_to(Path.cwd()), start, column, end)
            if path.name in ("history.rs", "strategy.rs", "reports.rs"):
                print("SYMBOL", symbols[path, start, column, end][-180:])


def lines_by_file(lcov):
    counts = defaultdict(dict)
    for line in lcov.read_text().splitlines():
        if line.startswith("SF:"):
            path = Path(line[3:]).resolve()
        elif line.startswith("DA:"):
            number, count, *_ = line[3:].split(",")
            counts[path][int(number)] = int(count)
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument("--check", action="store_true", help="fail on any uncovered line")
    args = parser.parse_args()
    sources = set(Path.cwd().glob("crates/*/src/**/*.rs"))
    if not sources:
        raise SystemExit("No production source files found")
    lcov, totals = export(args.run, args.report, sources)
    counts = lines_by_file(lcov)
    missing = sources.difference(counts)
    if missing:
        raise SystemExit(f"No coverage data for {sorted(missing)}")

    missed = total = 0
    for path in sorted(sources):
        lines = counts[path]
        gaps = sorted(number for number, hits in lines.items() if not hits)
        total += len(lines)
        missed += len(gaps)
        if gaps:
            print("UNCOVERED", path.relative_to(Path.cwd()), *gaps)
    print(f"Distinct source lines (LCOV): {total - missed}/{total}")
    for name in ("lines", "functions", "regions"):
        metric = totals[name]
        print(f"LLVM {name}: {metric['covered']}/{metric['count']} ({metric['percent']:.4f}%)")
    lines = totals["lines"]
    if args.check and (missed or lines["covered"] != lines["count"]):
        raise SystemExit("Production line coverage is below 100%")


if __name__ == "__main__":
    main()
