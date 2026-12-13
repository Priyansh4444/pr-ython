"""Summarize latency.py CSV from stdin in microseconds."""

import csv
import statistics
import sys
from collections import defaultdict


def summarize(rows):
    groups = defaultdict(list)
    for row in rows:
        first, wall = int(row["first_ns"]), int(row["wall_ns"])
        if not 0 < first <= wall:
            raise ValueError(f"invalid timing {row!r}")
        groups[row["workload"], row["engine"]].append((first, wall))

    for (case, engine), samples in sorted(groups.items()):
        first, wall = zip(*samples)
        # Nearest-rank percentile, including for a single trial.
        p95 = sorted(first)[(95 * len(samples) - 1) // 100]
        times = (statistics.median(first), p95, statistics.median(wall))
        yield case, engine, len(samples), *(f"{ns / 1000:.3f}" for ns in times)


if __name__ == "__main__":
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["workload", "engine", "runs", "first_us", "first_p95_us", "wall_us"])
    writer.writerows(summarize(csv.DictReader(sys.stdin)))
