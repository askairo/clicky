"""Run the CI smoke with a disposable login keychain on a hosted macOS runner."""

import ctypes
import fcntl
import os
from pathlib import Path
import secrets
import select
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time


def entry(path):
    try:
        return path.lstat()
    except FileNotFoundError:
        return None


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def rename_exclusive(source, destination):
    # Darwin <sys/stdio.h>: RENAME_EXCL checks the directory entry atomically,
    # including when the destination is a dangling link.
    rename = ctypes.CDLL(None, use_errno=True).renamex_np
    rename.argtypes = (ctypes.c_char_p, ctypes.c_char_p, ctypes.c_uint)
    rename.restype = ctypes.c_int
    if rename(os.fsencode(source), os.fsencode(destination), 0x00000004) != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))


class Supervisor:
    def __init__(self):
        self.status = 0
        self.cancelled = 0
        self.group = None
        self.lifetime_confirmed = True

    def cancel(self, signum, _frame):
        # Never raise through allocation, identity bookkeeping, or cleanup.
        if not self.cancelled:
            self.cancelled = signum
        if not self.status:
            self.status = 128 + signum

    def failure(self, stage, exc):
        code = 1
        if isinstance(exc, subprocess.CalledProcessError):
            code = exc.returncode if exc.returncode >= 0 else 128 - exc.returncode
            # Report only the command name. Arguments may include a passphrase.
            detail = exc.cmd[0] if isinstance(exc.cmd, list) else exc.cmd
        else:
            detail = str(exc)
        print(f"{stage} failed (status {code}): {detail}", file=sys.stderr)
        if not self.status:
            self.status = code

    def attempt(self, stage, action, *args, **kwargs):
        try:
            action(*args, **kwargs)
        except (OSError, RuntimeError, subprocess.CalledProcessError) as exc:
            self.failure(stage, exc)

    @staticmethod
    def group_exists(group):
        try:
            os.killpg(group, 0)
        except ProcessLookupError:
            return False
        return True

    def stop_group(self, process):
        for sig in (self.cancelled or signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(process.pid, sig)
            except ProcessLookupError:
                pass
            deadline = time.monotonic() + 2
            while time.monotonic() < deadline:
                if process.poll() is not None and not self.group_exists(process.pid):
                    return
                time.sleep(0.05)
        raise RuntimeError("writer group termination unconfirmed")

    @staticmethod
    def parse_pipe_writers(output, inode):
        target = f"->0x{inode:x}"
        pid = None
        writers = set()
        for field in output.splitlines():
            if field.startswith("p"):
                try:
                    pid = int(field[1:])
                except ValueError:
                    pid = None
            elif field.startswith("n") and pid is not None and field[1:] == target:
                writers.add(pid)
        return writers

    @staticmethod
    def pipe_writers(inode):
        try:
            result = subprocess.run(
                ["/usr/sbin/lsof", "-nP", "-F", "pfn"],
                stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=2,
                check=False,
            )
        except subprocess.TimeoutExpired as exc:
            raise RuntimeError("pipe writer scan timed out") from exc
        require(result.returncode == 0, "pipe writer scan failed")
        return Supervisor.parse_pipe_writers(result.stdout, inode)

    def confirm_pipe_eof(self, lifetime):
        readable, _, _ = select.select([lifetime], [], [], 0)
        require(readable and lifetime.read(1) == b"", "pipe writer termination unconfirmed")

    def reap_pipe_writers(self, lifetime):
        inode = os.fstat(lifetime.fileno()).st_ino
        deadline = time.monotonic() + 4
        term_sent = set()
        kill_sent = set()
        while time.monotonic() < deadline:
            readable, _, _ = select.select([lifetime], [], [], 0)
            if readable:
                require(lifetime.read(1) == b"", "unexpected lifetime pipe data")
                return
            writers = self.pipe_writers(inode) - {os.getpid()}
            for pid in writers:
                signum = signal.SIGKILL if pid in term_sent else signal.SIGTERM
                try:
                    os.kill(pid, signum)
                except ProcessLookupError:
                    pass
                if signum == signal.SIGTERM:
                    term_sent.add(pid)
                else:
                    kill_sent.add(pid)
            time.sleep(0.1)
        self.confirm_pipe_eof(lifetime)

    def command(self, args, *, operation=None, recovery=False, output=None):
        require(self.group is None, "previous writer group still active")
        require(recovery or not self.status, "setup or smoke stopped")
        security = args[0] == "security"
        require(not security or operation in {
            "create neutral keychain", "seed marker", "set neutral keychain settings",
            "unlock neutral keychain", "verify marker", "set login keychain settings",
            "unlock login keychain", "delete neutral keychain",
        }, "security operation label missing or invalid")
        quiet = security
        if quiet and output is None:
            output = subprocess.DEVNULL
        reader, writer = os.pipe()
        self.lifetime_confirmed = False
        started = time.monotonic()
        result_status = 1
        group_terminated = False
        pipe_eof = False
        try:
            with os.fdopen(reader, "rb", buffering=0) as lifetime:
                process = None
                try:
                    try:
                        process = subprocess.Popen(
                            args, start_new_session=True, pass_fds=(writer,), stdin=subprocess.DEVNULL,
                            stdout=output, stderr=subprocess.DEVNULL if quiet else None,
                        )
                        self.group = process.pid
                    finally:
                        os.close(writer)
                    self.wait_for_group(process, args, recovery, operation)
                    self.reap_pipe_writers(lifetime)
                    result_status = process.returncode
                    return result_status
                finally:
                    if process is None:
                        self.confirm_pipe_eof(lifetime)
                        pipe_eof = True
                        self.lifetime_confirmed = True
                    else:
                        if process.poll() is None or self.group_exists(process.pid):
                            self.stop_group(process)
                        group_terminated = process.poll() is not None and not self.group_exists(process.pid)
                        require(group_terminated, "writer group termination unconfirmed")
                        if not self.lifetime_confirmed:
                            self.reap_pipe_writers(lifetime)
                        self.confirm_pipe_eof(lifetime)
                        pipe_eof = True
                        self.lifetime_confirmed = True
                        self.group = None
                        if process.returncode is not None:
                            result_status = process.returncode
        finally:
            if security:
                elapsed = time.monotonic() - started
                print(
                    f"security operation={operation} elapsed_seconds={elapsed:.3f} "
                    f"status={result_status} process_group_terminated={str(group_terminated).lower()} "
                    f"pipe_eof={str(pipe_eof).lower()}", file=sys.stderr,
                )

    def wait_for_group(self, process, args, recovery, operation=None):
        stage = operation if args[0] == "security" else args[0]
        # Recovery reads and unregister have a bounded chance to finish even
        # when cancellation is pending. Ordinary writers stop on cancellation.
        deadline = None
        if args[0] == "security":
            deadline = time.monotonic() + (10 if recovery else 30)
        try:
            while process.poll() is None:
                if self.cancelled and not recovery:
                    break
                if deadline is not None and time.monotonic() >= deadline:
                    self.failure(stage, RuntimeError("command timed out"))
                    break
                time.sleep(0.05)
            if process.returncode:
                self.failure(stage, subprocess.CalledProcessError(process.returncode, args))
        finally:
            if process.poll() is None or self.group_exists(process.pid):
                self.failure(stage, RuntimeError("stopping remaining writer processes"))
                self.stop_group(process)


class Fixture:
    def __init__(self, home, supervisor):
        self.home = home
        self.library = home / "Library"
        self.keys = self.library / "Keychains"
        self.neutral = self.keys / "clicky-probe-neutral.keychain-db"
        self.login = self.keys / "login.keychain-db"
        self.directories = {}
        self.file = None
        self.lock = None
        self.supervisor = supervisor
        self.locked = False

    def check_directories(self):
        for path, identity in self.directories.items():
            current = entry(path)
            require(current and stat.S_ISDIR(current.st_mode) and current.st_uid == os.getuid()
                    and current.st_mode & 0o077 == 0 and os.path.samestat(identity, current),
                    "fixture directory changed")

    def owned(self, path):
        self.check_directories()
        current = entry(path)
        return current and self.file is not None and os.path.samestat(current, os.fstat(self.file))

    def pin(self, path, *, verify_marker=False):
        self.check_directories()
        observed = entry(path)
        require(observed and stat.S_ISREG(observed.st_mode) and observed.st_nlink == 1
                and observed.st_uid == os.getuid(), "unexpected database entry")
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        try:
            require(os.path.samestat(observed, os.fstat(fd)), "database changed while opening")
            if verify_marker:
                # A random item in the logical database survives Apple's atomic
                # commits. Ask about only this path; never print its value.
                with tempfile.TemporaryFile(dir=os.environ["RUNNER_TEMP"]) as result:
                    rc = self.supervisor.command(
                        ["security", "find-generic-password", *self.marker, "-w", path],
                        operation="verify marker", recovery=True, output=result,
                    )
                    result.seek(0)
                    expected = self.value.encode() + b"\n"
                    require(rc == 0 and result.read(len(expected) + 1) == expected,
                            "fixture marker could not be verified")
            self.check_directories()
            current = entry(path)
            require(current and current.st_nlink == 1 and os.path.samestat(current, observed),
                    "database changed during verification")
            if self.file is not None:
                os.close(self.file)
            self.file = fd
            fd = None
        finally:
            if fd is not None:
                os.close(fd)

    def write(self, path, args, *, seed=False, operation=None):
        # Only the supervised command and its in-group descendants may write
        # in this private per-job HOME. Check both names at the boundaries.
        other = self.login if path == self.neutral else self.neutral
        require(self.owned(path) and entry(other) is None, "unexpected pre-command database")
        rc = self.supervisor.command(args, operation=operation)
        self.check_directories()
        require(entry(other) is None, "other database name appeared during command")
        if not self.owned(path):
            require(os.fstat(self.file).st_nlink == 0, "previous database still linked")
            self.pin(path, verify_marker=True)
        elif seed and rc == 0:
            self.pin(path, verify_marker=True)

    def transfer(self, source, destination):
        require(self.owned(source), "source identity mismatch")
        rename_exclusive(source, destination)
        require(entry(source) is None and self.owned(destination), "transfer not confirmed")

    def login_identity(self):
        require(self.owned(self.login) and entry(self.neutral) is None, "login pin mismatch")
        pinned = os.fstat(self.file)
        require(pinned.st_nlink == 1, "unexpected login link count")
        return f"{pinned.st_dev}:{pinned.st_ino}"

    def run(self):
        self.directories[self.home] = self.home.lstat()
        self.lock = os.open(self.home, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        fcntl.flock(self.lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        require(os.path.samestat(os.fstat(self.lock), self.directories[self.home]), "private HOME changed")
        self.locked = True
        for path in (self.library, self.keys):
            self.check_directories()
            path.mkdir()
            self.directories[path] = path.lstat()
        self.check_directories()
        require(entry(self.neutral) is None and entry(self.login) is None, "keychain path occupied")

        self.supervisor.command(["security", "create-keychain", "-p", "", self.neutral],
                                operation="create neutral keychain")
        if entry(self.neutral) is not None:
            self.pin(self.neutral)
        if self.supervisor.status:
            return

        self.marker = ["-s", "clicky-ci-fixture", "-a", secrets.token_hex(24)]
        self.value = secrets.token_hex(32)
        self.write(self.neutral, ["security", "add-generic-password", *self.marker,
                                  "-w", self.value, self.neutral], seed=True, operation="seed marker")
        for args in (["set-keychain-settings", "-lut", "21600"], ["unlock-keychain", "-p", ""]):
            if self.supervisor.status:
                return
            self.write(self.neutral, ["security", *args, self.neutral], operation=(
                "set neutral keychain settings" if args[0] == "set-keychain-settings"
                else "unlock neutral keychain"))
        if self.supervisor.status:
            return
        self.transfer(self.neutral, self.login)
        # The marker was verified on this pinned database before the exclusive
        # rename. Confirm the exact login path still names that same file; the
        # native test performs the first post-transfer keychain operation.
        self.pin(self.login)
        os.environ["CLICKY_LOGIN_IDENTITY"] = self.login_identity()
        try:
            self.write(self.login, ["cargo", "test", "--locked", "--", "--test-threads=1"])
        finally:
            os.environ.pop("CLICKY_LOGIN_IDENTITY", None)

    def verify_home_removed(self):
        require(entry(self.home) is None, "private HOME still present")
        print("cleanup evidence: private HOME absent")

    def cleanup(self):
        require(self.locked, "cleanup withheld without exclusive HOME lock")
        require(self.supervisor.group is None, "cleanup withheld while writer termination is unconfirmed")
        require(self.supervisor.lifetime_confirmed, "cleanup withheld without pipe EOF confirmation")
        if self.keys not in self.directories:
            # Setup stopped before Keychains was claimed. Remove only the
            # recorded empty directories, checking each pinned identity first.
            for path in reversed(self.directories):
                expected = self.directories[path]
                current = entry(path)
                if not (current and stat.S_ISDIR(current.st_mode)
                        and current.st_uid == os.getuid() and current.st_mode & 0o077 == 0
                        and os.path.samestat(expected, current)):
                    self.supervisor.failure("remove empty directory",
                                            RuntimeError("fixture directory changed"))
                    return
                try:
                    path.rmdir()
                except OSError as exc:
                    self.supervisor.failure("remove empty directory", exc)
                    return
                if entry(path) is not None:
                    self.supervisor.failure("remove empty directory",
                                            RuntimeError("directory still present after removal"))
                    return
            print("cleanup evidence: partial-setup private HOME removed")
            return

        self.check_directories()
        if self.file is not None:
            if self.owned(self.login):
                self.supervisor.attempt("restore creation name", self.transfer, self.login, self.neutral)
            if self.owned(self.neutral):
                self.supervisor.attempt("unregister keychain", self.supervisor.command,
                                        ["security", "delete-keychain", self.neutral],
                                        operation="delete neutral keychain", recovery=True)
                require(self.supervisor.group is None, "unregister group termination unconfirmed")
                require(self.supervisor.lifetime_confirmed,
                        "unregister pipe EOF confirmation missing; cleanup withheld")
            else:
                self.supervisor.failure("unregister keychain", RuntimeError("creation name does not hold owned file"))

            # A failed or ineffective delete must fail the job. Still remove verified owned bytes.
            for path in (self.neutral, self.login):
                if self.owned(path):
                    self.supervisor.failure("verify keychain removal", RuntimeError("owned file still present"))
                    self.supervisor.attempt("unlink owned file", path.unlink)

        self.check_directories()
        require(entry(self.neutral) is None and entry(self.login) is None, "keychain path still occupied")
        if self.file is not None:
            require(os.fstat(self.file).st_nlink == 0, "owned file still linked elsewhere")
        shutil.rmtree(self.home)
        require(entry(self.home) is None, "private HOME still present after removal")
        print("cleanup evidence: owned keychain paths absent; private HOME removed")


def self_test_partial_setup_cleanup():
    with tempfile.TemporaryDirectory(prefix="clicky-partial-setup-") as root:
        home = Path(root) / "private-home"
        library = home / "Library"
        library.mkdir(parents=True, mode=0o700)
        home.chmod(0o700)
        library.chmod(0o700)
        supervisor = Supervisor()
        fixture = Fixture(home, supervisor)
        fixture.directories = {path: path.lstat() for path in (home, library)}
        fixture.locked = True
        fixture.cleanup()
        fixture.verify_home_removed()
        require(entry(home) is None and supervisor.status == 0,
                "partial-setup cleanup did not remove owned HOME")

    with tempfile.TemporaryDirectory(prefix="clicky-partial-foreign-") as root:
        home = Path(root) / "private-home"
        library = home / "Library"
        library.mkdir(parents=True, mode=0o700)
        home.chmod(0o700)
        library.chmod(0o700)
        foreign = library / "foreign-entry"
        foreign.write_text("preserve")
        supervisor = Supervisor()
        fixture = Fixture(home, supervisor)
        fixture.directories = {path: path.lstat() for path in (home, library)}
        fixture.locked = True
        fixture.cleanup()
        require(home.is_dir() and foreign.read_text() == "preserve" and supervisor.status != 0,
                "partial-setup cleanup changed foreign contents or hid failure")

    with tempfile.TemporaryDirectory(prefix="clicky-partial-replaced-") as root:
        home = Path(root) / "private-home"
        library = home / "Library"
        library.mkdir(parents=True, mode=0o700)
        home.chmod(0o700)
        library.chmod(0o700)
        supervisor = Supervisor()
        fixture = Fixture(home, supervisor)
        fixture.directories = {path: path.lstat() for path in (home, library)}
        fixture.locked = True
        library.rmdir()
        library.mkdir(mode=0o700)
        replacement = library / "foreign-entry"
        replacement.write_text("preserve")
        fixture.cleanup()
        require(home.is_dir() and replacement.read_text() == "preserve" and supervisor.status != 0,
                "partial-setup cleanup removed an unowned replacement or hid failure")
    print("self-test: partial-setup HOME removal and foreign-path preservation confirmed")


def self_test_cleanup_evidence():
    with tempfile.TemporaryDirectory(prefix="clicky-cleanup-test-") as root:
        home = Path(root) / "private-home"
        keys = home / "Library" / "Keychains"
        keys.mkdir(parents=True, mode=0o700)
        for directory in (home, home / "Library", keys):
            directory.chmod(0o700)
        neutral = keys / "clicky-probe-neutral.keychain-db"
        neutral.write_bytes(b"synthetic keychain")
        supervisor = Supervisor()
        fixture = Fixture(home, supervisor)
        fixture.directories = {path: path.lstat() for path in (home, home / "Library", keys)}
        fixture.file = os.open(neutral, os.O_RDONLY | os.O_NOFOLLOW)
        fixture.locked = True

        def delete_synthetic_keychain(*_args, **_kwargs):
            neutral.unlink()
            return 0

        supervisor.command = delete_synthetic_keychain
        fixture.cleanup()
        fixture.verify_home_removed()
        require(entry(home) is None and supervisor.status == 0,
                "synthetic successful cleanup did not attest HOME removal")
        os.close(fixture.file)

    for failure_kind in ("group", "eof"):
        with tempfile.TemporaryDirectory(prefix="clicky-cleanup-guard-") as root:
            home = Path(root) / "private-home"
            keys = home / "Library" / "Keychains"
            keys.mkdir(parents=True, mode=0o700)
            for directory in (home, home / "Library", keys):
                directory.chmod(0o700)
            neutral = keys / "clicky-probe-neutral.keychain-db"
            neutral.write_bytes(b"synthetic keychain")
            supervisor = Supervisor()
            fixture = Fixture(home, supervisor)
            fixture.directories = {path: path.lstat() for path in (home, home / "Library", keys)}
            fixture.file = os.open(neutral, os.O_RDONLY | os.O_NOFOLLOW)
            fixture.locked = True
            if failure_kind == "group":
                supervisor.group = 912346
            else:
                supervisor.lifetime_confirmed = False
            try:
                fixture.cleanup()
            except RuntimeError:
                pass
            else:
                raise RuntimeError(f"cleanup passed with unconfirmed {failure_kind}")
            require(home.is_dir() and fixture.owned(neutral)
                    and neutral.read_bytes() == b"synthetic keychain",
                    f"cleanup removed protected paths with unconfirmed {failure_kind}")
            os.close(fixture.file)
    print("self-test: positive cleanup/HOME evidence and group/EOF cleanup withholding confirmed")


def self_test_post_transfer_filesystem_pin():
    with tempfile.TemporaryDirectory(prefix="clicky-post-transfer-pin-") as root:
        home = Path(root) / "private-home"
        library = home / "Library"
        keys = library / "Keychains"
        keys.mkdir(parents=True, mode=0o700)
        for path in (home, library, keys):
            path.chmod(0o700)
        supervisor = Supervisor()

        def reject_command(*_args, **_kwargs):
            raise AssertionError("post-transfer filesystem pin issued a command")

        supervisor.command = reject_command
        fixture = Fixture(home, supervisor)
        fixture.directories = {path: path.lstat() for path in (home, library, keys)}
        fixture.neutral.write_bytes(b"synthetic database identity fixture")
        fixture.pin(fixture.neutral)
        original = os.fstat(fixture.file)
        fixture.transfer(fixture.neutral, fixture.login)
        fixture.pin(fixture.login)
        require(fixture.owned(fixture.login) and entry(fixture.neutral) is None
                and os.path.samestat(original, os.fstat(fixture.file)),
                "post-transfer filesystem identity was not preserved")
        require(fixture.login_identity() == f"{original.st_dev}:{original.st_ino}",
                "incorrect Rust fixture identity")
        os.close(fixture.file)
        fixture.file = None
    print("self-test: post-transfer login pin verified by filesystem identity without command")


def self_test_observability():
    class FakeProcess:
        pid = 912345
        returncode = 0

        def poll(self):
            return self.returncode

    supervisor = Supervisor()
    supervisor.wait_for_group = lambda process, _args, _recovery, _operation: None
    supervisor.reap_pipe_writers = lambda lifetime: None
    supervisor.confirm_pipe_eof = lambda lifetime: None
    supervisor.group_exists = lambda _pid: False
    real_popen = subprocess.Popen
    captured = []

    def fake_popen(*_args, **_kwargs):
        return FakeProcess()

    try:
        subprocess.Popen = fake_popen
        real_stderr = sys.stderr
        sys.stderr = tempfile.TemporaryFile(mode="w+t")
        try:
            rc = supervisor.command(
                ["security", "synthetic-operation", "secret-argument"],
                operation="verify marker", recovery=True,
            )
            sys.stderr.seek(0)
            captured.append(sys.stderr.read())
        finally:
            sys.stderr.close()
            sys.stderr = real_stderr
    finally:
        subprocess.Popen = real_popen
    require(rc == 0 and supervisor.lifetime_confirmed,
            "synthetic security command did not complete its lifetime gates")
    record = captured[0]
    require("operation=verify marker" in record and "elapsed_seconds=" in record
            and "status=0" in record and "process_group_terminated=true" in record
            and "pipe_eof=true" in record,
            "security observability record omitted operation or lifecycle evidence")
    require("secret-argument" not in record and "synthetic-operation" not in record,
            "security observability record exposed command arguments")

    timeout_supervisor = Supervisor()
    stuck = FakeProcess()
    stuck.returncode = None
    clock = [0.0]
    real_monotonic, real_sleep = time.monotonic, time.sleep
    failures = []
    timeout_supervisor.failure = lambda stage, exc: failures.append((stage, str(exc)))
    timeout_supervisor.group_exists = lambda _pid: False
    timeout_supervisor.stop_group = lambda process: setattr(process, "returncode", -signal.SIGKILL)
    try:
        time.monotonic = lambda: clock[0]
        time.sleep = lambda _seconds: clock.__setitem__(0, clock[0] + 31)
        timeout_supervisor.wait_for_group(stuck, ["security", "ignored"], False, "unlock login keychain")
    finally:
        time.monotonic, time.sleep = real_monotonic, real_sleep
    require(any(stage == "unlock login keychain" and detail == "command timed out"
                for stage, detail in failures),
            "synthetic security timeout was not attributed to its operation")
    print("self-test: security operation label, timeout attribution, group termination, and pipe EOF confirmed")


def self_test_escaped_writer():
    inode = 7965418187710294715
    require(Supervisor.parse_pipe_writers(
        "p4242\nn->0x6e8ad9a39de86abb\n", inode) == {4242},
        "observed lsof pipe inode format was not parsed")

    supervisor = Supervisor()
    reader, writer = os.pipe()
    child = subprocess.Popen(
        [sys.executable, "-c", "import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print('ready', flush=True); time.sleep(30)"],
        start_new_session=True, pass_fds=(writer,), stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
    )
    supervisor.pipe_writers = lambda _inode: {child.pid}
    sent = []
    real_kill = os.kill

    def tracked_kill(pid, signum):
        if pid == child.pid:
            sent.append(signum)
        return real_kill(pid, signum)

    try:
        require(select.select([child.stdout], [], [], 2)[0],
                "escaped writer startup timed out")
        require(child.stdout.readline().strip() == "ready", "escaped writer failed to start")
        child.stdout.close()
        os.close(writer)
        writer = None
        os.kill = tracked_kill
        with os.fdopen(reader, "rb", buffering=0) as lifetime:
            supervisor.reap_pipe_writers(lifetime)
            supervisor.confirm_pipe_eof(lifetime)
        require(signal.SIGTERM in sent and signal.SIGKILL in sent,
                "escaped writer did not receive bounded TERM then KILL")
        child.wait(timeout=2)
        print("self-test: escaped writer TERM→KILL and pipe EOF confirmed")
    finally:
        os.kill = real_kill
        if child.stdout and not child.stdout.closed:
            child.stdout.close()
        for fd in (reader, writer):
            if fd is not None:
                try:
                    os.close(fd)
                except OSError:
                    pass
        if child.poll() is None:
            real_kill(child.pid, signal.SIGKILL)
            child.wait(timeout=2)

    with tempfile.TemporaryDirectory(prefix="clicky-self-test-") as root:
        home = Path(root) / "private-home"
        keys = home / "Library" / "Keychains"
        keys.mkdir(parents=True, mode=0o700)
        for directory in (home, home / "Library", keys):
            directory.chmod(0o700)
        keychain = keys / "clicky-probe-neutral.keychain-db"
        keychain.write_text("retained keychain")
        failed = Supervisor()
        reader, writer = os.pipe()
        child = subprocess.Popen(
            [sys.executable, "-c", "import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print('ready', flush=True); time.sleep(30)"],
            start_new_session=True, pass_fds=(writer,), stdin=subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
        )
        try:
            require(select.select([child.stdout], [], [], 2)[0],
                    "unregister failure writer startup timed out")
            require(child.stdout.readline().strip() == "ready",
                    "unregister failure writer failed to start")
            child.stdout.close()
            os.close(writer)
            writer = None

            def unregister_failure(supervisor):
                supervisor.group = None
                supervisor.lifetime_confirmed = False
                raise RuntimeError("pipe writer scan failed")

            failed.command = lambda *_args, **_kwargs: unregister_failure(failed)
            fixture = Fixture(home, failed)
            fixture.directories = {path: path.lstat() for path in (home, home / "Library", keys)}
            fixture.file = os.open(keychain, os.O_RDONLY | os.O_NOFOLLOW)
            fixture.locked = True
            try:
                try:
                    fixture.cleanup()
                except RuntimeError as exc:
                    require("EOF confirmation" in str(exc),
                            "cleanup failed for an unexpected reason")
                else:
                    raise RuntimeError("cleanup passed after unregister pipe scan failure")
                require(child.poll() is None and home.is_dir()
                        and keychain.read_text() == "retained keychain"
                        and fixture.owned(keychain) and not failed.lifetime_confirmed
                        and failed.status == 1,
                        "unregister pipe scan failure removed protected paths or lost failure")
            finally:
                os.close(fixture.file)
        finally:
            if child.stdout and not child.stdout.closed:
                child.stdout.close()
            os.close(reader)
            if child.poll() is None:
                child.send_signal(signal.SIGTERM)
                try:
                    child.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait(timeout=2)
            if writer is not None:
                os.close(writer)
    print("self-test: unregister pipe scan failure preserved keychain path and private HOME while child remained alive")


def main():
    if sys.argv[1:] == ["--self-test"]:
        self_test_observability()
        self_test_escaped_writer()
        self_test_cleanup_evidence()
        self_test_partial_setup_cleanup()
        self_test_post_transfer_filesystem_pin()
        return 0
    if sys.argv[1:] == ["--self-test-escaped-writer"]:
        self_test_escaped_writer()
        return 0
    require(not sys.argv[1:], "unexpected arguments")
    require(sys.platform == "darwin" and os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.environ.get("CLICKY_NATIVE_CREDENTIAL_SMOKE") == "1"
            and Path(os.environ["RUNNER_TEMP"]).is_absolute(), "requires hosted macOS smoke")
    os.umask(0o077)
    for name, directory in (("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")):
        if not os.environ.get(name):
            os.environ[name] = str(Path.home() / directory)

    supervisor = Supervisor()
    for sig in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, supervisor.cancel)

    fixture = Fixture(Path(tempfile.mkdtemp(prefix="clicky-native-home.", dir=os.environ["RUNNER_TEMP"])), supervisor)
    try:
        os.environ["HOME"] = str(fixture.home)
        supervisor.attempt("native smoke", fixture.run)
    finally:
        supervisor.attempt("cleanup", fixture.cleanup)
        supervisor.attempt("verify HOME removal", fixture.verify_home_removed)
        for fd in (fixture.file, fixture.lock):
            if fd is not None:
                supervisor.attempt("close fixture descriptor", os.close, fd)
    if supervisor.cancelled:
        print(f"runner cancellation received (signal {supervisor.cancelled})", file=sys.stderr)
    return supervisor.status


if __name__ == "__main__":
    sys.exit(main())
