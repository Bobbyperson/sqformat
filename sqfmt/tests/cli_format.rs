use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT: AtomicUsize = AtomicUsize::new(0);

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "sqformat-cli-format-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_sqformat"));
        command.current_dir(&self.0).env("RAYON_NUM_THREADS", "2");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command().args(args).output().unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn check_and_diff_never_write_and_report_changes() {
    let fixture = Fixture::new();
    let source = "foo(1)\n";
    fixture.write("a.nut", source);
    for option in ["--check", "--diff"] {
        let result = fixture.run(&[option, "a.nut"]);
        assert_eq!(result.status.code(), Some(1));
        assert_eq!(fs::read_to_string(fixture.0.join("a.nut")).unwrap(), source);
    }
    assert!(fixture.run(&["-iq", "a.nut"]).status.success());
    assert!(fixture.run(&["--check", "a.nut"]).status.success());
}

#[test]
fn undecodable_files_and_stdin_fail_without_a_panic() {
    let fixture = Fixture::new();
    fixture.write("invalid.nut", b"\xff\n");
    for args in [
        vec!["invalid.nut"],
        vec!["--check", "invalid.nut"],
        vec!["-riq", "."],
    ] {
        let output = fixture.run(&args);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("panicked"));
    }
    let mut child = fixture
        .command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"\xff").unwrap();
    assert_eq!(child.wait_with_output().unwrap().status.code(), Some(1));
}

#[cfg(unix)]
#[test]
fn traversal_errors_fail_in_normal_and_check_modes() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    fixture.write("private/nested/a.nut", "foo()\n");
    let path = fixture.0.join("private");
    for mode in [0, 0o400] {
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        // Root bypasses Unix permissions; assert failures when the OS enforces them.
        let denied = fs::read_dir(&path).is_err() || fs::metadata(path.join("nested")).is_err();
        let normal = fixture.run(&["-rq", "."]);
        let check = fixture.run(&["--check", "-rq", "."]);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        if denied {
            for output in [normal, check] {
                assert_eq!(output.status.code(), Some(1));
                assert!(String::from_utf8_lossy(&output.stderr).contains("private"));
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn formatting_follows_links_once_and_deduplicates_paths() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new();
    fixture.write("a.nut", "foo()\n");
    symlink(".", fixture.0.join("loop")).unwrap();
    symlink("a.nut", fixture.0.join("alias.nut")).unwrap();
    let output = fixture.run(&["--check", "-rv", ".", "./a.nut", "alias.nut"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("[1/1]"));
    assert!(stderr.contains("1 file left unchanged."));
}

#[cfg(unix)]
#[test]
fn atomic_write_preserves_mode_and_symlink() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let fixture = Fixture::new();
    fixture.write("a.nut", "foo(1)\n");
    fs::set_permissions(fixture.0.join("a.nut"), fs::Permissions::from_mode(0o640)).unwrap();
    symlink("a.nut", fixture.0.join("alias.nut")).unwrap();
    assert!(fixture.run(&["-iq", "alias.nut"]).status.success());
    assert_eq!(
        fs::read_to_string(fixture.0.join("a.nut")).unwrap(),
        "foo( 1 )\n"
    );
    assert_eq!(
        fs::metadata(fixture.0.join("a.nut"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o640
    );
    assert!(
        fs::symlink_metadata(fixture.0.join("alias.nut"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!fs::read_dir(&fixture.0).unwrap().any(|entry| {
        entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")
    }));
}

#[cfg(unix)]
#[test]
fn failed_atomic_write_leaves_original_bytes_and_cleans_temporary_file() {
    let fixture = Fixture::new();
    let source = format!("function f(){{{}}}\n", "foo();".repeat(500));
    fixture.write("a.nut", &source);
    let output = Command::new("sh")
        .args([
            "-c",
            "trap '' XFSZ; ulimit -f 1; exec \"$1\" -iq a.nut",
            "atomic-write-test",
            env!("CARGO_BIN_EXE_sqformat"),
        ])
        .current_dir(&fixture.0)
        .env("RAYON_NUM_THREADS", "2")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(fixture.0.join("a.nut")).unwrap(), source);
    assert_eq!(fs::read_dir(&fixture.0).unwrap().count(), 1);
}

#[test]
fn disabled_regions_cannot_truncate_files_during_inplace_formatting() {
    let fixture = Fixture::new();
    let source = "// fmt: off\nlocal a = [\n// fmt: on\n]\nbar()\n";
    fixture.write("a.nut", source);
    assert!(fixture.run(&["-iq", "a.nut"]).status.success());
    let formatted = fs::read_to_string(fixture.0.join("a.nut")).unwrap();
    assert!(formatted.contains("bar()"));
    assert!(fixture.run(&["--check", "a.nut"]).status.success());
    let source = "// fmt: off extra words\nfoo()\n";
    fixture.write("b.nut", source);
    let failed = fixture.run(&["-iq", "--column-limit", "11", "b.nut"]);
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(fs::read_to_string(fixture.0.join("b.nut")).unwrap(), source);
}

#[test]
fn config_discovery_overrides_and_validation_work_through_cli() {
    let fixture = Fixture::new();
    fixture.write(
        ".sqformat.toml",
        "indent_style = \"space\"\nindent_width = 2\n",
    );
    fixture.write("nested/a.nut", "function f(){foo()}\n");
    let output = fixture
        .command()
        .current_dir(fixture.0.join("nested"))
        .arg("a.nut")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("\n  foo()\n")
    );
    let output = fixture.run(&["--indent-width", "3", "nested/a.nut"]);
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("\n   foo()\n")
    );
    for setting in [
        "indent_style = \"spaceship\"\n",
        "indent_width = 0\n",
        "indent_width = 17\n",
    ] {
        fixture.write(".sqformat.toml", setting);
        assert_eq!(fixture.run(&["nested/a.nut"]).status.code(), Some(1));
    }
    fixture.write(".sqformat.toml", "");
    for args in [
        vec!["--indent-style", "spaceship", "nested/a.nut"],
        vec!["--indent-width", "0", "nested/a.nut"],
        vec!["--indent-width", "18446744073709551615", "nested/a.nut"],
    ] {
        assert_eq!(fixture.run(&args).status.code(), Some(1));
    }
    assert_eq!(
        fixture
            .run(&["--config", "missing.toml", "nested/a.nut"])
            .status
            .code(),
        Some(1)
    );
}

#[test]
fn bom_and_crlf_survive_inplace_and_check() {
    let fixture = Fixture::new();
    fixture.write("a.nut", "\u{feff}function f(){\r\nfoo()\r\n}\r\n");
    assert!(fixture.run(&["-iq", "a.nut"]).status.success());
    assert_eq!(
        fs::read_to_string(fixture.0.join("a.nut")).unwrap(),
        "\u{feff}function f()\r\n{\r\n\tfoo()\r\n}\r\n"
    );
    assert!(fixture.run(&["--check", "a.nut"]).status.success());
}

#[test]
fn parse_failures_are_plain_errors_and_do_not_hide_other_lint_files() {
    let fixture = Fixture::new();
    fixture.write("bad.nut", "function broken( {\n");
    fixture.write("good.nut", "void function Poll(){wait 0}\n");
    let result = fixture.run(&["--lint", "--github-actions", "--quiet", "."]);
    assert_eq!(result.status.code(), Some(1));
    let stdout = String::from_utf8(result.stdout).unwrap();
    assert!(stdout.contains("::error file=./bad.nut"));
    assert!(stdout.contains("[wait-zero]"));
    assert!(!stdout.contains('\u{1b}'));
    for mut command in [fixture.command(), {
        let mut c = fixture.command();
        c.env("NO_COLOR", "1");
        c
    }] {
        let output = command.args(["bad.nut"]).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!output.stderr.contains(&0x1b));
    }
}

#[test]
fn deeply_recursive_lint_inputs_do_not_abort_the_batch() {
    let fixture = Fixture::new();
    fixture.write(
        "long.nut",
        format!(
            "void function Long(){{local x = {}; print(x)}}\n",
            vec!["1"; 5000].join("+")
        ),
    );
    fixture.write(
        "deep.nut",
        format!(
            "void function Deep(){{{}wait 0{}}}\n",
            "{".repeat(4000),
            "}".repeat(4000)
        ),
    );
    fixture.write("good.nut", "void function Poll(){wait 0}\n");
    let result = fixture.run(&["--lint", "--github-actions", "--quiet", "."]);
    assert_eq!(
        result.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(String::from_utf8_lossy(&result.stdout).contains("file=./good.nut"));
    assert!(!String::from_utf8_lossy(&result.stderr).contains("stack overflow"));
}
