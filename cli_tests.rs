use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
};

static ID: AtomicUsize = AtomicUsize::new(0);

struct Manifest(PathBuf);
impl Manifest {
    fn new(text: &str) -> Self {
        let dir = env::temp_dir().join(format!(
            "graph-plan-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("test.graph");
        fs::write(&path, text).unwrap();
        Self(path)
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_build-graph-planner"))
            .arg(&self.0)
            .args(args)
            .output()
            .unwrap()
    }
    fn run_stdin(&self, args: &[&str], bytes: &[u8]) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_build-graph-planner"))
            .arg(&self.0)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(bytes).unwrap();
        child.wait_with_output().unwrap()
    }
}
impl Drop for Manifest {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.0.parent().unwrap());
    }
}

fn expect_ok(result: Output, stdout: &str, stderr: &str) {
    assert!(result.status.success(), "{result:?}");
    assert_eq!(String::from_utf8(result.stdout).unwrap(), stdout);
    assert_eq!(String::from_utf8(result.stderr).unwrap(), stderr);
}

fn expect_error(result: Output, expected: &str) {
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    assert!(String::from_utf8(result.stderr).unwrap().contains(expected));
}

const SAMPLE: &str = include_str!("demo.graph");

#[test]
fn full_waves_ignore_manifest_order() {
    let expected = "1\tcore\n1\tdocs\n1\tschema\n2\tapi\n2\tweb\n3\tpackage\n";
    expect_ok(Manifest::new(SAMPLE).run(&["full"]), expected, "");
    let reversed = SAMPLE.lines().rev().collect::<Vec<_>>().join("\n");
    expect_ok(Manifest::new(&reversed).run(&["full"]), expected, "");
}

#[test]
fn goal_uses_only_its_prerequisite_closure() {
    expect_ok(
        Manifest::new(SAMPLE).run(&["full", "--target", "web"]),
        "1\tschema\n2\tweb\n",
        "",
    );
}

#[test]
fn overlapping_goals_are_deduplicated() {
    expect_ok(
        Manifest::new(SAMPLE).run(&[
            "full", "--target", "api", "--target", "web", "--target", "api",
        ]),
        "1\tcore\n1\tschema\n2\tapi\n2\tweb\n",
        "",
    );
}

#[test]
fn incremental_does_not_rebuild_clean_sibling_prerequisites() {
    expect_ok(Manifest::new(SAMPLE).run(&["changed","db/schema.sql"]),
        "1\tschema\tinput:db/schema.sql\n2\tapi\tdependency:schema\n2\tweb\tdependency:schema\n3\tpackage\tdependency:api\n", "");
}

#[test]
fn shared_owners_and_duplicate_inputs() {
    expect_ok(Manifest::new(SAMPLE).run(&["changed","common/license.txt","common/license.txt","unknown"]),
        "1\tcore\tinput:common/license.txt\n1\tdocs\tinput:common/license.txt\n2\tapi\tdependency:core\n3\tpackage\tdependency:api\n",
        "untracked input: unknown\n");
}

#[test]
fn outside_goal_is_not_untracked() {
    expect_ok(
        Manifest::new(SAMPLE).run(&["changed", "docs/index.md", "--target", "api"]),
        "",
        "",
    );
}

#[test]
fn empty_changes_are_not_full_build() {
    expect_ok(Manifest::new(SAMPLE).run(&["changed"]), "", "");
}

#[test]
fn shorter_invalidation_witness_wins_even_when_wave_is_later() {
    let graph = Manifest::new("a: | a.txt\nb: a |\nc: b z |\nz: | z.txt");
    expect_ok(
        graph.run(&["changed", "z.txt", "a.txt"]),
        "1\ta\tinput:a.txt\n1\tz\tinput:z.txt\n2\tb\tdependency:a\n3\tc\tdependency:z\n",
        "",
    );
}

#[test]
fn rejects_closed_cycle_without_blocked_consumer_in_witness() {
    let graph = Manifest::new("aa-blocked: x |\nx: y |\ny: x |\nindependent: |");
    expect_error(
        graph.run(&["full", "--target", "independent"]),
        "dependency cycle: x -> y -> x",
    );
}

#[test]
fn rejects_self_edge() {
    expect_error(
        Manifest::new("loop: loop |").run(&["full"]),
        "dependency cycle: loop -> loop",
    );
}

#[test]
fn rejects_bad_manifest_with_line_numbers() {
    for (graph, error) in [
        ("# comment\napi: nowhere |", "line 2: unknown dependency"),
        ("x: |\nx: |", "line 2: duplicate target"),
        ("x: | ../escape", "line 1: invalid or duplicate input"),
        ("x: x x |", "line 1: invalid or duplicate dependency"),
        ("x: | src/a src/a", "line 1: invalid or duplicate input"),
        ("x: | |", "line 1: invalid or duplicate input"),
        ("x:", "line 1: expected '|'"),
    ] {
        expect_error(Manifest::new(graph).run(&["full"]), error);
    }
}

#[test]
fn rejects_bad_cli_input() {
    let graph = Manifest::new(SAMPLE);
    expect_error(
        graph.run(&["full", "--target", "UNKNOWN"]),
        "unknown goal: UNKNOWN",
    );
    expect_error(
        graph.run(&["full", "core/lib.rs"]),
        "only accepted in changed mode",
    );
    expect_error(
        graph.run(&["changed", "/absolute"]),
        "invalid workspace-relative path",
    );
    expect_error(graph.run(&["changed", "--target"]), "--target needs a name");
}

#[test]
fn double_dash_and_windows_manifest_line_endings() {
    let graph = Manifest::new("foo: | -changes\r\n");
    expect_ok(
        graph.run(&["changed", "--", "-changes"]),
        "1\tfoo\tinput:-changes\n",
        "",
    );
}

#[test]
fn deep_chain_does_not_use_call_stack_recursion() {
    let size = 20000;
    let mut manifest = format!("t{size:05}: | root\n");
    for i in (1..size).rev() {
        use std::fmt::Write;
        writeln!(manifest, "t{i:05}: t{:05} |", i + 1).unwrap();
    }
    let output = Manifest::new(&manifest).run(&["changed", "root", "--target", "t00001"]);
    assert!(output.status.success());
    let out = String::from_utf8(output.stdout).unwrap();
    assert_eq!(out.lines().count(), size);
    assert_eq!(out.lines().next(), Some("1\tt20000\tinput:root"));
    assert_eq!(out.lines().last(), Some("20000\tt00001\tdependency:t00002"));
}

#[test]
fn nul_delimited_paths_match_positional_inputs() {
    let manifest = Manifest::new(SAMPLE);
    let expected = manifest.run(&["changed", "--target", "package", "db/schema.sql", "missing"]);
    let result = manifest.run_stdin(
        &["changed", "--stdin0", "--target", "package", "missing"],
        b"db/schema.sql\0db/schema.sql\0",
    );
    assert!(result.status.success());
    assert_eq!(result.stdout, expected.stdout);
    assert_eq!(result.stderr, expected.stderr);
}

#[test]
fn nul_stream_validation_is_atomic() {
    let manifest = Manifest::new(SAMPLE);
    expect_ok(manifest.run_stdin(&["changed", "--stdin0"], b""), "", "");
    for (input, message) in [
        (&b"db/schema.sql\0missing"[..], "NUL-terminated paths"),
        (&b"db/schema.sql\0\xff\0"[..], "must be UTF-8"),
        (&b"db/schema.sql\0\0"[..], "invalid workspace-relative path"),
    ] {
        expect_error(manifest.run_stdin(&["changed", "--stdin0"], input), message);
    }
    expect_error(
        manifest.run(&["full", "--stdin0"]),
        "only accepted in changed mode",
    );
    expect_error(
        manifest.run(&["changed", "--stdin0", "--stdin0"]),
        "supplied once",
    );
}

#[cfg(target_os = "linux")]
#[test]
fn documented_git_command_plans_both_rename_paths_and_rejects_bad_revision() {
    let graph = Manifest::new("old: | old.txt\nnew: | new.txt\npackage: old new |");
    let repo = graph.0.parent().unwrap();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?}: {result:?}");
        result.stdout
    };
    git(&["init", "-q", "--template="]);
    fs::write(repo.join("old.txt"), "same content\n").unwrap();
    git(&["add", "old.txt"]);
    let commit = |message| {
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            message,
        ]);
    };
    commit("old path");
    git(&["mv", "old.txt", "new.txt"]);
    commit("new path");
    assert_eq!(
        git(&[
            "-c",
            "diff.renames=true",
            "diff",
            "--name-only",
            "-z",
            "HEAD^",
            "HEAD"
        ]),
        b"new.txt\0"
    );

    fs::copy(&graph.0, repo.join("demo.graph")).unwrap();
    let example = include_str!("README.md")
        .split_once("### Pipe a Git change list\n\n```sh\n")
        .unwrap()
        .1
        .split_once("\n```")
        .unwrap()
        .0;
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_build-graph-planner"));
    let path = env::join_paths(
        std::iter::once(bin.parent().unwrap().to_path_buf())
            .chain(env::split_paths(&env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let run = |base| {
        Command::new("bash")
            .arg("-c")
            .arg(example.replace("BASE", base))
            .current_dir(repo)
            .env("PATH", &path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap()
    };
    expect_ok(
        run("HEAD^"),
        "1\tnew\tinput:new.txt\n1\told\tinput:old.txt\n2\tpackage\tdependency:new\n",
        "",
    );
    expect_ok(run("HEAD"), "", "");
    let bad = run("missing-revision");
    assert!(!bad.status.success(), "{bad:?}");
    assert!(bad.stdout.is_empty(), "{bad:?}");
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("missing-revision"),
        "{bad:?}"
    );
}
