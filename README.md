# Build Graph Planner

Plan exactly which targets to rebuild after a file changes, and group independent targets into waves that can run in parallel. This is a **planner**, not a build runner: it emits tab-separated rows, never invokes a target or evaluates shell commands, and does not inspect the paths in a manifest.

## Try it

```sh
cargo run --locked --offline -- demo.graph full
cargo run --locked --offline -- demo.graph changed db/schema.sql --target package
```

The second command produces this TSV (displayed with spaces):

```text
1  schema   input:db/schema.sql
2  api      dependency:schema
2  web      dependency:schema
3  package  dependency:api
```

The change reaches both API and web, but does not rebuild their unrelated, clean prerequisites. Each dependency reason is one immediate predecessor on a shortest invalidation path, not an exhaustive list. A target may appear later than its reason would suggest because it must wait for **all** selected prerequisites.

## Manifest and CLI contract

```text
# target: zero-or-more prerequisites | zero-or-more direct input paths
api: core schema | services/api/main.rs
core: | core/lib.rs common/license.txt
schema: | db/schema.sql
```

- Target declarations may appear in any order; names and dependencies are case-sensitive. Names start with an ASCII letter or digit and can contain ASCII letters, digits, periods, underscores, slashes, or dashes.
- Paths are UTF-8, literal, workspace-relative and compared exactly. Use slashes; empty, dot, and parent segments, whitespace, control characters, colons, pipes, hashes, and backslashes are rejected. Shared input ownership is supported. An untracked changed path is written to stderr; a tracked path outside the requested goals is not an error.
- `full` selects every target or the transitive prerequisite closure of repeated `--target NAME` flags. `changed` intersects that scope with the downstream closure of the supplied paths. An empty change set yields an empty plan. Use `--` before path arguments beginning with a dash.
- Output is `wave<TAB>target` in full mode; changed mode adds `<TAB>input:path` or `<TAB>dependency:target`. Waves are one-based and sorted lexically across each wave. Validation errors and malformed input exit with status 2; an untracked input is only a diagnostic.
- The entire manifest is validated before planning. Cycles fail even outside the requested goal, with a deterministic closed path such as `schema -> types -> schema`, rather than a list of all blocked nodes.

### Pipe a Git change list

```sh
(
    changes=$(mktemp) || exit
    trap 'rm -f -- "$changes"' EXIT
    git diff --no-renames --name-only -z BASE HEAD -- >"$changes" &&
        build-graph-planner demo.graph changed --stdin0 --target package <"$changes"
)
```

`--stdin0` is available in changed mode. It adds UTF-8, NUL-terminated paths from
stdin to positional paths, avoiding shell word splitting and command-line size
limits. An empty stream is valid. Invalid UTF-8, empty records, a missing final
NUL, or paths outside the manifest's path grammar fail without emitting a partial
plan. Replace `BASE` and `HEAD` with the revisions you want to compare and run
the example from the repository root in Bash. `--no-renames` reports a rename
as a deletion and an addition, so consumers of both paths are invalidated. The
temporary file and `&&` ensure planning starts only after Git succeeds: an
invalid revision must not look like a successful empty plan.

## Design and trade-offs

1. Intern target names in lexical order. Keep both prerequisite and consumer edges and an inverted path-to-owner index.
2. Validate dependency cycles with iterative DFS. A back edge into the active stack gives an actual cycle witness without recursive stack growth.
3. Walk prerequisite edges for requested goals. Run multi-source BFS from all changed-file owners; first visits provide shortest invalidation witnesses. Seeds are ordered by path then target and consumer edges by target, so witness selection is reproducible.
4. Run Kahn's algorithm on the selected subgraph. Emit each current ready set as a complete barrier wave. Graph traversal is linear in vertices and edges; building ordered indexes, sorting changed input paths, and sorting ready waves add comparison costs. Parsed graph and traversal storage are linear in vertices, edges and declared inputs, plus the lengths of strings. Equal-duration, unlimited-worker work is the useful mental model: a bounded executor may instead benefit from scheduling dependents as soon as prerequisites finish.

Incremental mode assumes unchanged prerequisites already exist and are valid. It does not hash files, discover dependencies, persist state, detect a dirty environment, resolve wildcards or symlinks, or load a particular ecosystem’s build files. If a file was removed or renamed, pass the old path too so its declared consumers are invalidated. This is a development portfolio project, not a production build-system deployment.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo test --locked --offline
cargo build --release --locked --offline
python3 benchmark.py
```

The integration suite spawns the real CLI and checks stdout, stderr and exit codes. On Linux it also runs the example above against a temporary repository (requires Bash and Git). Coverage includes a diamond, multiple overlapping goals, shared inputs, an irrelevant changed file, malformed manifests, cycle witnesses, and a 20,000-target chain. The benchmark generates a 100,000-target, 198,000-edge layered graph by default and verifies both result sizes. On a Linux x86-64 sandbox with Rust 1.100.0, end-to-end five-run medians were **202.1 ms full** (100,000 rows) and **185.7 ms changed** (5,050 rows). Both include parsing the whole manifest and capturing output; this synthetic result is not a general speedup claim.
