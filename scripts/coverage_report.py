"""Measure production code in the Rust tests and installed PyO3 extension."""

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
    profiles = sorted(run.glob("test-*.profraw"))
    if not profiles:
        raise SystemExit("No test profiles were written")
    # Keep zero counters. Sparse merging can drop a variant of the PyO3
    # entry point shared by the test executable and the installed module.
    subprocess.run([tools / "llvm-profdata", "merge", *profiles, "-o", merged], check=True)
    extension, *tests = objects(run / "binaries.jsonl")
    args = [extension, "-instr-profile", merged]
    for binary in tests:
        args.extend(["-object", binary])
    args.extend(["-sources", *sorted(sources)])
    llvm = tools / "llvm-cov"
    result = subprocess.run(
        [llvm, "report", *args], stderr=subprocess.PIPE, text=True, check=True
    )
    if result.stderr:
        print(result.stderr, end="")
    if "mismatched data" in result.stderr:
        raise SystemExit("Coverage profile does not match the compiled objects")

    lcov = report / "workspace.lcov"
    with lcov.open("w") as stream:
        subprocess.run([llvm, "export", "-format=lcov", *args], stdout=stream, check=True)
    raw = subprocess.check_output([llvm, "export", "-summary-only", *args])
    data = json.loads(raw)["data"][0]
    subprocess.run(
        [
            llvm,
            "show",
            "-format=html",
            "-show-line-counts-or-regions",
            "-output-dir",
            report / "html",
            *args,
        ],
        check=True,
    )
    return data, lcov


def lines_by_file(lcov):
    counts = defaultdict(dict)
    for line in lcov.read_text().splitlines():
        if line.startswith("SF:"):
            path = Path(line[3:]).resolve()
        elif line.startswith("DA:"):
            number, count, *_ = line[3:].split(",")
            counts[path][int(number)] = int(count)
    return counts


def summarize(data, counts, sources):
    files = {Path(item["filename"]).resolve(): item["summary"] for item in data["files"]}
    missing = sources.difference(files.keys() & counts.keys())
    if missing:
        raise SystemExit(f"No coverage data for {sorted(missing)}")
    if set(files) != sources:
        raise SystemExit("Unexpected files in the production coverage report")
    total = missed = 0
    for path in sorted(sources):
        lines = counts[path]
        gaps = sorted(number for number, hits in lines.items() if not hits)
        total += len(lines)
        missed += len(gaps)
        if gaps:
            print("UNCOVERED", path.relative_to(Path.cwd()), *gaps)
    return {
        "source_lines": {"count": total, "covered": total - missed},
        "totals": data["totals"],
        "files": {str(path.relative_to(Path.cwd())): value for path, value in files.items()},
    }


def check_summary(summary):
    totals = summary["totals"]
    for name in ("source_lines", "lines", "functions"):
        metric = summary["source_lines"] if name == "source_lines" else totals[name]
        if not metric["count"] or metric["count"] != metric["covered"]:
            raise SystemExit(f"Production coverage for {name} is below 100%")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument("--check", action="store_true", help="require all lines and functions")
    args = parser.parse_args()
    sources = set(Path.cwd().glob("crates/*/src/**/*.rs"))
    if not sources:
        raise SystemExit("No production source files found")
    data, lcov = export(args.run, args.report, sources)
    summary = summarize(data, lines_by_file(lcov), sources)
    (args.report / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    lines = summary["source_lines"]
    print(f"Distinct source lines (LCOV): {lines['covered']}/{lines['count']}")
    for name in ("lines", "functions", "regions"):
        metric = summary["totals"][name]
        print(f"LLVM {name}: {metric['covered']}/{metric['count']} ({metric['percent']:.4f}%)")
    if args.check:
        check_summary(summary)


if __name__ == "__main__":
    main()
