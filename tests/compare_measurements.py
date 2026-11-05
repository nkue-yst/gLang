"""同一環境の5組のJSONLから、ケース欠落・回帰・C0の時間と所有量を検査する。"""
import json
import sys
from pathlib import Path


def read(path, route):
    rows = {}
    for line in path.read_text(encoding="utf-8-sig").splitlines():
        row = json.loads(line)
        key = (row["case"], row.get("count", 0))
        assert row["path"] == route and key not in rows, (path, key)
        assert row["warm"] >= 30 and row["samples"] >= 100, (path, key)
        rows[key] = row
    return rows


def expected(route):
    host = {(f"C4-{name}", 0) for name in ("local", "once", "eight", "view")}
    if route == "cpp":
        return host
    rows = {("timer", 0)}
    for dimension in (2, 3):
        rows.update((f"C0-{dimension}d", n) for n in (1000, 10000, 100000))
        rows.update((f"C3-{dimension}d", n) for n in (0, 1, 63, 64, 65))
    rows.update((f"C1-{mode}", 2048) for mode in
                ("straight", "uniform", "alternate", "seeded", "short", "read"))
    rows.update((f"C2-{pattern}-{percent}-{mode}", 2000)
                for pattern in ("cluster", "spread") for percent in (0, 1, 10, 50, 100)
                for mode in ("cycle", "update"))
    if route == "batch":
        rows |= host | {("C3-scalar", 0)}
    return rows


def compare(directory):
    failures = []
    medians = {}
    for run in range(1, 6):
        for route in ("batch", "cpp", "reference", "native"):
            paths = [directory / f"{label}-{route}-{run}.jsonl" for label in ("old", "new")]
            old, new = [read(path, route) for path in paths]
            assert old.keys() == new.keys() == expected(route), paths
            for key, row in new.items():
                case, count = key
                base = old[key]
                def require(ok, rule):
                    if not ok:
                        failures.append((run, route, key, rule, base["median_ns"], row["median_ns"]))

                if route != "cpp":
                    for field in ("live", "bytecode_hash", "allocations"):
                        require(row[field] == base[field], field)
                    require(row["allocations"] == 0, "allocation")
                if route not in ("batch", "cpp") or case == "timer":
                    continue
                if case.startswith("C0"):
                    if count == 100000:
                        require(row["median_ns"] <= 5_000_000 and row["p95_ns"] <= 6_000_000, "C0 time")
                        for field in ("owned", "peak"):
                            require(row[field] <= base[field] * 1.1, field)
                else:
                    tolerance = max(base["median_ns"] * .1, 1000)
                    require(row["median_ns"] <= base["median_ns"] + tolerance, "regression")
                    series = medians.setdefault((route, key), ([], []))
                    series[0].append(base["median_ns"])
                    series[1].append(row["median_ns"])
    for key, (old, new) in medians.items():
        tolerance = max(min(old) * .1, 1000)
        if max(old) - min(old) > tolerance or max(new) - min(new) > tolerance:
            failures.append((key, "repeat under stable conditions", min(old), max(old), min(new), max(new)))
    if failures:
        for failure in failures:
            print(failure)
        return 1
    print("Passed five process pairs, C0 time and memory, C1-C4 regressions, all inputs and live counts.")
    return 0


if __name__ == "__main__":
    sys.exit(compare(Path(sys.argv[1])))
