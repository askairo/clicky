"""Run the native macOS credential smoke in a private per-job HOME."""

import os
from pathlib import Path
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time


class ProcessGroupUnconfirmed(RuntimeError):
    pass


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def directory_pin(path, uid):
    current = path.lstat()
    require(stat.S_ISDIR(current.st_mode) and current.st_uid == uid
            and stat.S_IMODE(current.st_mode) == 0o700,
            "private HOME directory check failed")
    return current.st_dev, current.st_ino, current.st_uid


def prepare_home(runner_temp):
    root = Path(runner_temp).resolve(strict=True)
    root_stat = root.stat()
    uid = os.geteuid()
    require(os.getuid() == uid and uid != 0 and stat.S_ISDIR(root_stat.st_mode),
            "hosted runner identity check failed")
    home = Path(tempfile.mkdtemp(prefix="p30-native-home.", dir=root))
    pins = {}
    try:
        home.chmod(0o700)
        pins[home] = directory_pin(home, uid)
        library = home / "Library"
        keys = library / "Keychains"
        library.mkdir(mode=0o700)
        pins[library] = directory_pin(library, uid)
        keys.mkdir(mode=0o700)
        pins[keys] = directory_pin(keys, uid)
        return root, home, uid, pins
    except BaseException:
        try:
            for path, expected in pins.items():
                current = directory_pin(path, uid)
                require(current == expected, "partial HOME identity changed")
            verify_tree(home, uid)
            shutil.rmtree(home)
        except (OSError, RuntimeError):
            pass
        raise


def verify_home(root, home, uid, pins):
    require(home.parent == root and home.name.startswith("p30-native-home."),
            "private HOME location check failed")
    require(set(pins) == {home, home / "Library", home / "Library" / "Keychains"},
            "private HOME layout check failed")
    for path, expected in pins.items():
        current = directory_pin(path, uid)
        require(current == expected, "private HOME identity changed")


def verify_tree(path, uid):
    def traversal_error(error):
        raise error

    for parent, directories, files in os.walk(
        path, topdown=True, onerror=traversal_error, followlinks=False
    ):
        parent_path = Path(parent)
        for name in directories + files:
            item = parent_path / name
            current = item.lstat()
            require(current.st_uid == uid and not stat.S_ISLNK(current.st_mode)
                    and (stat.S_ISDIR(current.st_mode) or stat.S_ISREG(current.st_mode)),
                    "private HOME contains an unexpected entry")


def cleanup_home(root, home, uid, pins):
    verify_home(root, home, uid, pins)
    verify_tree(home, uid)
    shutil.rmtree(home)
    require(not home.exists() and not home.is_symlink(), "private HOME cleanup unconfirmed")


def group_exists(group):
    try:
        os.killpg(group, 0)
    except ProcessLookupError:
        return False
    return True


def stop_group(process):
    for signum, grace in ((signal.SIGTERM, 2.0), (signal.SIGKILL, 2.0)):
        try:
            os.killpg(process.pid, signum)
        except ProcessLookupError:
            pass
        deadline = time.monotonic() + grace
        while time.monotonic() < deadline:
            if process.poll() is not None and not group_exists(process.pid):
                return
            time.sleep(0.05)
    raise RuntimeError("test process group did not stop")


def run_test(command, cwd, env, timeout):
    process = subprocess.Popen(command, cwd=cwd, env=env, start_new_session=True,
                               stdin=subprocess.DEVNULL)
    timed_out = False
    try:
        try:
            status = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
    finally:
        try:
            if process.poll() is None or group_exists(process.pid):
                stop_group(process)
            require(process.poll() is not None and not group_exists(process.pid),
                    "test process cleanup unconfirmed")
        except (OSError, RuntimeError) as exc:
            raise ProcessGroupUnconfirmed("test process group termination unconfirmed") from exc
    if timed_out:
        raise RuntimeError("native smoke timed out")
    require(status == 0, f"native smoke failed with status {status}")


def self_test():
    with tempfile.TemporaryDirectory(prefix="p30-native-self-test.") as root_name:
        root, home, uid, pins = prepare_home(root_name)
        verify_home(root, home, uid, pins)
        library = home / "Library"
        keys = library / "Keychains"
        library.chmod(0o755)
        try:
            verify_home(root, home, uid, pins)
        except RuntimeError:
            pass
        else:
            raise RuntimeError("self-test accepted changed directory permissions")
        library.chmod(0o700)

        moved_keys = home / "Keychains-saved"
        keys.rename(moved_keys)
        keys.mkdir(mode=0o700)
        try:
            verify_home(root, home, uid, pins)
        except RuntimeError:
            pass
        else:
            raise RuntimeError("self-test accepted a replaced keychain directory")
        keys.rmdir()
        moved_keys.rename(keys)

        marker = home / "Library" / "Keychains" / "synthetic-fixture"
        marker.write_text("synthetic", encoding="utf-8")
        verify_tree(home, uid)
        outside = Path(root_name) / "outside"
        outside.write_text("synthetic", encoding="utf-8")
        link = keys / "unexpected-link"
        link.symlink_to(outside)
        try:
            verify_tree(home, uid)
        except RuntimeError:
            pass
        else:
            raise RuntimeError("self-test accepted a symlink in the private HOME")
        link.unlink()
        cleanup_home(root, home, uid, pins)
        require(not home.exists(), "self-test HOME cleanup failed")
        run_test([sys.executable, "-c", "pass"], Path.cwd(), os.environ.copy(), timeout=5)
        try:
            run_test([sys.executable, "-c", "import time; time.sleep(30)"],
                     Path.cwd(), os.environ.copy(), timeout=0.1)
        except RuntimeError as exc:
            require(str(exc) == "native smoke timed out", "self-test timeout recovery failed")
        else:
            raise RuntimeError("self-test accepted a timed-out process")
    print("self-test: current runner identity, isolated HOME pinning, and cleanup passed")


def main(argv):
    if argv == ["--self-test"]:
        self_test()
        return 0
    require(not argv, "unexpected arguments")
    require(os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted",
            "native smoke requires an ephemeral hosted runner")

    runner_home = Path.home()
    root, home, uid, pins = prepare_home(os.environ["RUNNER_TEMP"])
    env = os.environ.copy()
    env["HOME"] = str(home)
    env["RUNNER_TEMP"] = str(root)
    env["CLICKY_NATIVE_CREDENTIAL_SMOKE"] = "1"
    env["CLICKY_EXPECTED_UID"] = str(uid)
    for path, variable in (
        (home, "CLICKY_HOME_PIN"),
        (home / "Library", "CLICKY_LIBRARY_PIN"),
        (home / "Library" / "Keychains", "CLICKY_KEYS_PIN"),
    ):
        device, inode, _owner = pins[path]
        env[variable] = f"{device}:{inode}"
    env.setdefault("CARGO_HOME", str(runner_home / ".cargo"))
    env.setdefault("RUSTUP_HOME", str(runner_home / ".rustup"))

    cleanup_authorized = True
    try:
        verify_home(root, home, uid, pins)
        repository = Path(__file__).resolve().parents[2]
        run_test(["cargo", "test", "--locked", "--", "--test-threads=1"],
                 repository / "src-tauri", env, timeout=8 * 60)
        verify_home(root, home, uid, pins)
        print("macOS native smoke passed under the existing runner identity")
    except ProcessGroupUnconfirmed:
        cleanup_authorized = False
        raise
    finally:
        if cleanup_authorized:
            cleanup_home(root, home, uid, pins)
        else:
            print("private HOME cleanup withheld: process group termination unconfirmed", file=sys.stderr)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, RuntimeError, subprocess.CalledProcessError) as exc:
        print(f"macOS native smoke blocked: {type(exc).__name__}: {exc}", file=sys.stderr)
        sys.exit(1)
