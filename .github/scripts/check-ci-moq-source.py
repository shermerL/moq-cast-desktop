"""Exercise source selection with a nested Git package and no external dependencies."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile

PREPARE = Path(__file__).with_name("prepare-ci-moq-source.py").resolve()
URL = "https://github.com/moq-dev/moq.git"


def check(root):
    repo = root / "upstream"
    app = root / "consumer"
    for crate in (repo / "rs/kio", repo / "rs/kio/macros", app):
        (crate / "src").mkdir(parents=True)
        (crate / "src/lib.rs").touch()
    (repo / "Cargo.toml").write_text('''[workspace]
resolver = "2"
members = ["rs/kio", "rs/kio/macros"]
[workspace.package]
version = "0.1.0"
[workspace.dependencies]
kio-macros = { path = "rs/kio/macros" }
''')
    (repo / "rs/kio/Cargo.toml").write_text('''[package]
name = "kio"
version.workspace = true
edition = "2021"
[dependencies]
kio-macros.workspace = true
''')
    (repo / "rs/kio/macros/Cargo.toml").write_text('''[package]
name = "kio-macros"
version.workspace = true
edition = "2021"
[lib]
proc-macro = true
''')
    env = dict(os.environ, CARGO_HOME=str(root / "seed"), RUNNER_TEMP=str(root),
               CARGO_TARGET_DIR=str(root / "target"), CARGO_NET_GIT_FETCH_WITH_CLI="true",
               GIT_CONFIG_GLOBAL=str(root / "gitconfig"), GIT_CONFIG_NOSYSTEM="1",
               GIT_ALLOW_PROTOCOL="file")

    def run(*args, cwd=app):
        return subprocess.check_output(args, cwd=cwd, env=env, text=True).strip()

    run("git", "config", "--global", f"url.{repo.as_uri()}.insteadOf", URL)
    run("git", "init", "--quiet", cwd=repo)
    run("git", "add", ".", cwd=repo)
    run("git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
        "commit", "--quiet", "-m", "fixture", cwd=repo)
    rev = run("git", "rev-parse", "HEAD", cwd=repo)
    (app / "Cargo.toml").write_text(f'''[package]
name = "consumer"
version = "0.1.0"
edition = "2021"
[dependencies]
kio = {{ git = "{URL}", rev = "{rev}" }}
''')
    run("cargo", "generate-lockfile")
    # Start the CI sequence with a lock but without the Git cache that created it.
    env["CARGO_HOME"] = str(root / "cargo")
    run(sys.executable, PREPARE, "Cargo.lock")
    run("cargo", "fetch", "--locked")
    run("cargo", "check", "--frozen")
    if (root / "cargo/config.toml").exists():
        raise AssertionError("A regular Git pin must not install a source replacement")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        check(Path(temp).resolve())
