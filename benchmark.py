"""Generate a synthetic layered graph and time the optimized CLI end to end."""
import argparse
import pathlib
import statistics
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--width", type=int, default=1000)
    parser.add_argument("--layers", type=int, default=100)
    parser.add_argument("--trials", type=int, default=5)
    parser.add_argument("--binary", type=pathlib.Path, default=pathlib.Path("target/release/build-graph-planner"))
    args = parser.parse_args()
    if args.width < 2 or min(args.layers, args.trials) < 1:
        parser.error("width must be >=2; layers and trials must be >=1")
    with tempfile.TemporaryDirectory(prefix="graph-plan-bench-") as directory:
        graph = pathlib.Path(directory) / "synthetic.graph"
        def label(layer, column):
            return f"target-{layer:06}-{column:06}"
        with graph.open("w", encoding="utf-8") as out:
            for layer in range(args.layers):
                for column in range(args.width):
                    if layer == 0:
                        print(f"{label(layer, column)}: | src/{column}", file=out)
                    else:
                        print(f"{label(layer, column)}: {label(layer - 1, column)} "
                              f"{label(layer - 1, (column + 1) % args.width)} |", file=out)
        expected = [
            ("full", [], args.layers * args.width),
            ("one changed input", ["src/0"], sum(min(i + 1, args.width) for i in range(args.layers))),
        ]
        print(f"targets={args.width * args.layers:,} edges={2 * args.width * (args.layers - 1):,}")
        for label, changes, rows in expected:
            samples = []
            for _ in range(args.trials):
                started = time.perf_counter_ns()
                mode = "changed" if changes else "full"
                result = subprocess.run(
                    [args.binary.resolve(), graph, mode, *changes], check=True, capture_output=True
                )
                samples.append((time.perf_counter_ns() - started) / 1e6)
                assert result.stdout.count(b"\n") == rows and not result.stderr
            print(f"{label}: {rows:,} rows, median {statistics.median(samples):.1f} ms ({args.trials} trials)")


if __name__ == "__main__":
    main()
