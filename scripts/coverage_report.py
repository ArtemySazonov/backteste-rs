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
        [tools / "llvm-profdata", "merge", "-sparse", *run.glob("*.profraw"), "-o", merged],
        check=True,
    )
    extension, *tests = objects(run / "binaries.jsonl")
    args = [extension, "-instr-profile", merged]
    for binary in tests:
        args.extend(["-object", binary])
    args.extend(["-sources", *sorted(sources)])
    llvm = tools / "llvm-cov"
    subprocess.run([llvm, "report", *args], check=True)
    lcov = report / "workspace.lcov"
    with lcov.open("w") as stream:
        subprocess.run([llvm, "export", "-format=lcov", *args], stdout=stream, check=True)
    return lcov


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
    counts = lines_by_file(export(args.run, args.report, sources))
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
    print(f"Production lines: {total - missed}/{total} ({100 * (total - missed) / total:.4f}%)")
    if args.check and missed:
        raise SystemExit(f"{missed} production lines are uncovered")


if __name__ == "__main__":
    main()
