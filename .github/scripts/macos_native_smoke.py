"""Hosted macOS only. Never run this script or the test executable as root."""

from contextlib import contextmanager
import ctypes
import itertools
import errno
import json
import os
from pathlib import Path
import pwd
import secrets
import select
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import uuid


CASE = 'native_credential_store_write_read_update_delete'
CLEAN = {'PATH': '/usr/bin:/bin:/usr/sbin:/sbin', 'LC_ALL': 'C'}
SUDO = ['/usr/bin/sudo', '-n', '--']
DSCL = ['/usr/bin/dscl', '.']
DONE = 'clicky: verified native CRUD and deletion'
EMPTY = 'clicky: safe to remove empty private HOME'
END = 'clicky: process group ended, EOF confirmed, native passed'
CANCEL = 0
WRITER_STARTED = False
NO_WRITER = 'clicky: setup refused before native writer'


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def cancel(signum, _frame):
    global CANCEL
    CANCEL = signum


def audit():
    # Darwin bsm/audit.h auditinfo_addr: auid, mask[2], termid[6], asid, flags.
    info = (ctypes.c_uint32 * 12)()
    require(ctypes.CDLL(None).getaudit_addr(ctypes.byref(info), ctypes.sizeof(info)) == 0,
            'audit identity unavailable')
    return info[0], info[9]


def identity(uid, runner, runner_audit, current, real, effective, groups):
    auid, session = current
    require(100000 <= uid < 1000000 and real == effective == auid == uid
            and runner > 0 and uid not in (runner, runner_audit[0])
            and session not in (0, 0xffffffff, runner_audit[1])
            and runner_audit[1] not in (0, 0xffffffff)
            and not {0, 80}.intersection(groups), 'unverified login identity')


def pin(path, uid, mode):
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == uid
            and stat.S_IMODE(info.st_mode) == mode and path.resolve(strict=True) == path,
            'unexpected private directory')
    return f'{info.st_dev}:{info.st_ino}'


def run(args):
    return subprocess.run(args, env=CLEAN, cwd='/', stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, text=True, timeout=15, check=True).stdout.strip()


def require_success(output):
    lines = output.splitlines()
    require(lines.count(DONE) == 1 and sum(line.startswith('test ' + CASE + ' ...') for line in lines) == 1
            and sum(line.startswith('test result: ok. 1 passed; 0 failed; 0 ignored;') for line in lines) == 1,
            'missing exact native test success or CRUD receipt')


def supervised(args, timeout=90, *, log_output=False):
    # Only the unprivileged new user can launch this writer. Require both its
    # process group and every holder of the inherited pipe to be gone.
    reader, writer = os.pipe()
    with os.fdopen(reader, 'rb', buffering=0) as lifetime, tempfile.TemporaryFile() as output:
        try:
            child = subprocess.Popen(args, start_new_session=True, pass_fds=(writer,),
                                     stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)
        finally:
            os.close(writer)
        deadline = time.monotonic() + timeout
        try:
            while child.poll() is None:
                require(not CANCEL and time.monotonic() < deadline, 'native writer cancelled or timed out')
                time.sleep(0.05)
        finally:
            with cleanup_evidence('native process group recovery'):
                try:
                    os.killpg(child.pid, 0)
                except ProcessLookupError:
                    pass
                else:
                    for sig in (signal.SIGTERM, signal.SIGKILL):
                        # Reap before probing again. Darwin can return EPERM for
                        # a group containing only an unreaped zombie.
                        child.poll()
                        try:
                            os.killpg(child.pid, sig)
                        except ProcessLookupError:
                            break
                        try:
                            child.wait(timeout=0.5)
                        except subprocess.TimeoutExpired:
                            continue
                    child.wait(timeout=3)
                    raise RuntimeError('unexpected live native process group; cleanup withheld')
        require(select.select([lifetime], [], [], 3)[0] and lifetime.read(1) == b'',
                'native writer EOF not confirmed')
        output.seek(0)
        text = output.read(65537).decode('utf-8', errors='replace')
        require(len(text) < 65537, 'excessive test output')
        if log_output:
            for line in text.splitlines():
                if line.startswith(('native credential ', 'test result:', 'test ', 'fixture ')):
                    print('native |', line, flush=True)
        return child.returncode, text


def inside():
    global WRITER_STARTED
    require(sys.platform == 'darwin' and os.environ.get('CLICKY_TRUSTED_PR') == 'true'
            and os.environ.get('RUNNER_ENVIRONMENT') == 'github-hosted'
            and os.environ.get('GITHUB_ACTIONS') == 'true' and not CANCEL, 'untrusted login')
    uid, runner, auid, session = map(int, sys.argv[2:6])
    name, home_id, executable = sys.argv[6:]
    home = Path(os.environ['HOME'])
    require(home.parent.parent == Path('/private/tmp') and home.parent.name.startswith('clicky-session.')
            and home.name == 'clicky-native-home.' + name and Path(executable).parent == home.parent
            and Path(executable).name.startswith('native_credential_smoke-'), 'invalid staging paths')
    current = audit()
    print(f'login ruid={os.getuid()} euid={os.geteuid()} audit={current} runner={runner} runner_audit={(auid, session)}', flush=True)
    identity(uid, runner, (auid, session), current, os.getuid(), os.geteuid(),
             {*os.getgroups(), os.getgid(), os.getegid()})
    account = pwd.getpwuid(uid)
    require(os.isatty(0) and account.pw_name == name and account.pw_gid == 20
            and account.pw_dir == str(home) and Path.cwd() == home
            and run(['/usr/bin/dsmemberutil', 'checkmembership', '-U', name, '-G', 'admin'])
            == 'user is not a member of the group', 'login account, terminal or membership mismatch')
    require(pin(home, uid, 0o700) == home_id and not any(home.iterdir()), 'reused HOME')
    print('login: private HOME empty, nonadmin=true', flush=True)
    os.umask(0o077)
    library = home / 'Library'
    keys = library / 'Keychains'
    tmp = home / 'tmp'
    dirs = {}
    safe = True
    try:
        for path in (tmp, library, keys):
            path.mkdir(mode=0o700)
            dirs[path] = pin(path, uid, 0o700)
        os.environ.clear()
        os.environ.update(CLEAN, HOME=str(home), TMPDIR=str(tmp), RUNNER_TEMP=str(home.parent),
                          GITHUB_ACTIONS='true', RUNNER_ENVIRONMENT='github-hosted',
                          CLICKY_NATIVE_CREDENTIAL_SMOKE='1', CLICKY_TEST_UID=str(uid),
                          CLICKY_RUNNER_UID=str(runner), CLICKY_AUDIT_SESSION=str(current[1]),
                          CLICKY_RUNNER_SESSION=str(session), CLICKY_HOME_PIN=home_id,
                          CLICKY_LIBRARY_PIN=dirs[library], CLICKY_KEYS_PIN=dirs[keys])
        require(not CANCEL, 'cancelled before native test')
        safe = False
        WRITER_STARTED = True
        code, text = supervised([executable, '--exact', CASE, '--nocapture', '--test-threads=1', '--color', 'never'],
                                log_output=True)
        safe = True
        require(code == 0 and not CANCEL, 'native test failed')
        require_success(text)
    finally:
        with cleanup_evidence('private directory cleanup'):
            if safe:
                require(pin(home, uid, 0o700) == home_id, 'HOME changed')
                for path, expected in reversed(list(dirs.items())):
                    require(pin(path, uid, 0o700) == expected, 'fixture directory changed')
                    path.rmdir()
                require(not any(home.iterdir()), 'unexpected HOME contents')
                if WRITER_STARTED:
                    print(EMPTY, flush=True)
    print(END, flush=True)


@contextmanager
def cleanup_evidence(stage):
    # A failed recovery must not mask the reason we entered the finally block.
    original = sys.exc_info()[1]
    try:
        yield
    except Exception as exc:
        print(f'{stage} failed: {exc}', file=sys.stderr, flush=True)
        if original is None:
            raise


class Terminal:
    def __init__(self, pid, master):
        self.pid = pid
        self.master = master
        self.status = None
        self.eof = False
        self.data = bytearray()

    def poll(self, discard=False):
        if self.status is None:
            child, result = os.waitpid(self.pid, os.WNOHANG)
            if child == self.pid:
                self.status = result
        if self.eof:
            if self.status is None:
                time.sleep(0.05)
            return
        if select.select([self.master], [], [], 0.05)[0]:
            try:
                chunk = os.read(self.master, 4096)
            except OSError as error:
                if error.errno != errno.EIO:
                    raise
                chunk = b''
            self.eof = not chunk
            if not discard:
                self.data.extend(chunk)
                require(len(self.data) < 131072, 'excessive login output')

    def complete(self):
        return self.status is not None and self.eof

    def send(self, sig):
        # Reconfirm parentage immediately before each signal. ECHILD is not
        # evidence that this PID is still ours, even during cancellation.
        child, status = os.waitpid(self.pid, os.WNOHANG)
        if child == self.pid:
            self.status = status
            return
        require(child == 0, 'login child identity unknown')
        os.kill(self.pid, sig)

    def stop(self):
        # Only signal our own unreaped direct child. Never enumerate users or
        # assume the process group of a privileged wrapper is the test group.
        for sig in (signal.SIGTERM, signal.SIGKILL):
            if self.complete():
                break
            if self.status is None:
                with cleanup_evidence('login signal ' + sig.name):
                    self.send(sig)
            until = time.monotonic() + 2
            while not self.complete() and time.monotonic() < until:
                try:
                    self.poll(discard=True)
                except OSError as exc:
                    print(f'login recovery poll failed: {exc}', file=sys.stderr)
                    time.sleep(0.1)
        require(self.complete(), 'login termination or terminal EOF unconfirmed')

    def collect(self, timeout=150):
        deadline = time.monotonic() + timeout
        try:
            while not self.complete():
                require(not CANCEL, 'login cancelled')
                require(time.monotonic() < deadline, 'login timed out')
                self.poll()
            require(not CANCEL, 'login cancelled')
            lines = self.data.decode('utf8', errors='replace').splitlines()
            for line in lines:
                print('login |', line)
            return self.status, lines
        except BaseException:
            with cleanup_evidence('bounded login recovery'):
                self.stop()
            print('native writer receipt unavailable; VM disposal required', file=sys.stderr)
            raise
        finally:
            print(f'login waitpid={self.status} terminal_eof={self.eof}', flush=True)
            with cleanup_evidence('close terminal'):
                os.close(self.master)


def login(args):
    # forkpty gives login a controlling terminal with no network listener.
    pid, master = os.forkpty()
    if pid == 0:
        try:
            os.chdir('/')
            os.execve(args[0], args, CLEAN)
        finally:
            os._exit(127)
    return Terminal(pid, master).collect()


def receipts(status, lines):
    # Only after waitpid AND terminal EOF. Non-protocol diagnostic lines are
    # allowed, but every protocol marker must match the exact exit path.
    markers = [line for line in lines if line in (EMPTY, END, NO_WRITER)]
    success = status == 0 and markers == [EMPTY, END]
    refused = status is not None and status != 0 and markers in ([EMPTY], [NO_WRITER])
    return success or refused, success


def artifact(records):
    paths = [Path(r['executable']) for r in records if r.get('reason') == 'compiler-artifact'
             and r['target']['name'] == 'native_credential_smoke' and r['target']['kind'] == ['test']
             and r['profile']['test'] and r.get('executable')]
    require(len(paths) == 1 and paths[0].name.startswith('native_credential_smoke-'),
            'missing or ambiguous native test executable')
    return paths[0]


def account_matches(record, guid):
    return run(DSCL + ['-read', record, 'GeneratedUID']) == 'GeneratedUID: ' + guid


def hosted():
    runner = os.getuid()
    require(sys.platform == 'darwin' and runner == os.geteuid() != 0 and not CANCEL
            and all(os.environ.get(k) == v for k, v in {
                'GITHUB_ACTIONS': 'true', 'RUNNER_ENVIRONMENT': 'github-hosted',
                'GITHUB_EVENT_NAME': 'pull_request', 'GITHUB_REF': 'refs/pull/1/merge',
                'GITHUB_HEAD_REF': 'task-p30-20261226', 'CLICKY_TRUSTED_PR': 'true',
            }.items()) and os.environ.get('GITHUB_REPOSITORY', '').lower() == 'askairo/clicky',
            'requires trusted hosted macOS PR')
    runner_audit = audit()
    require(runner_audit[1] not in (0, 0xffffffff), 'missing runner audit session')
    build = subprocess.run(['cargo', 'test', '--locked', '--no-run', '--test', 'native_credential_smoke',
                            '--message-format=json'], check=True, stdout=subprocess.PIPE, text=True,
                           timeout=300, env={**os.environ, 'CLICKY_NATIVE_CREDENTIAL_SMOKE': '0'})
    source = artifact(map(json.loads, build.stdout.splitlines()))
    require(stat.S_ISREG(source.lstat().st_mode) and source.stat().st_uid == runner,
            'unexpected test artifact')
    name = 'clicky' + secrets.token_hex(8)
    uid = 100000 + secrets.randbelow(900000)
    guid = str(uuid.uuid4()).upper()
    record = '/Users/' + name
    users = run(DSCL + ['-list', '/Users', 'UniqueID']).splitlines()
    require(users and all(name not in line.split() and str(uid) not in line.split() for line in users)
            and uid not in (runner, runner_audit[0]), 'account collision')
    for lookup, key in ((pwd.getpwuid, uid), (pwd.getpwnam, name)):
        try:
            lookup(key)
        except KeyError:
            continue
        raise RuntimeError('existing account')
    stage = Path(tempfile.mkdtemp(prefix='clicky-session.', dir='/private/tmp'))
    home = stage / ('clicky-native-home.' + name)
    script, binary = stage / 'session.py', stage / source.name
    created = False
    home_owner = runner
    safe = True
    stage_mode = 0o700
    stage_id = pin(stage, runner, stage_mode)
    home_id = None
    try:
        for src, dst, mode in ((Path(__file__), script, 0o444), (source, binary, 0o555)):
            shutil.copyfile(src, dst)
            dst.chmod(mode)
        stage.chmod(0o711)
        stage_mode = 0o711
        require(pin(stage, runner, stage_mode) == stage_id, 'staging directory replaced')
        home.mkdir(mode=0o700)
        home_id = pin(home, runner, 0o700)
        require(not CANCEL, 'cancelled before account setup')
        run(SUDO + DSCL + ['-create', record, 'GeneratedUID', guid])
        created = True
        for key, value in [('UniqueID', str(uid)), ('PrimaryGroupID', '20'),
                           ('NFSHomeDirectory', str(home)), ('UserShell', '/bin/sh'), ('Password', '*')]:
            require(not CANCEL and account_matches(record, guid), 'account setup interrupted')
            run(SUDO + DSCL + ['-create', record, key, value])
        account = pwd.getpwnam(name)
        require(account.pw_uid == uid and account.pw_gid == 20 and account.pw_dir == str(home)
                and pwd.getpwuid(uid).pw_name == name and pin(home, runner, 0o700) == home_id,
                'unverified account setup')
        run(SUDO + ['/usr/sbin/chown', '-h', f'{uid}:20', str(home)])
        home_owner = uid
        require(not CANCEL and pin(home, uid, 0o700) == home_id, 'unexpected HOME ownership')
        args = SUDO + ['/usr/bin/login', '-fq', name, '/usr/bin/env', '-i',
                       'HOME=' + str(home), 'PATH=' + CLEAN['PATH'], 'LC_ALL=C',
                       'GITHUB_ACTIONS=true', 'RUNNER_ENVIRONMENT=github-hosted', 'CLICKY_TRUSTED_PR=true',
                       '/bin/sh', '-c', 'test "$(/usr/bin/id -ru)" = "$1" && '
                       'test "$(/usr/bin/id -u)" = "$1" && exec /usr/bin/python3 -IB "$2" --inside "$1" "$3" "$4" "$5" "$6" "$7" "$8"',
                       'guard', str(uid), str(script), str(runner), *map(str, runner_audit),
                       name, home_id, str(binary)]
        safe = False
        status, lines = login(args)
        safe, success = receipts(status, lines)
        print(f'writer receipt permits removal={safe} native_success={success}', flush=True)
        require(success, 'login failed or incomplete native receipt')
    finally:
        with cleanup_evidence('account and HOME cleanup'):
            require(safe, 'unconfirmed login or writer cleanup; withholding removal for VM disposal')
            require(pin(stage, runner, stage_mode) == stage_id, 'staging identity changed')
            if created:
                require(account_matches(record, guid), 'refusing to delete foreign account')
                require(pin(home, home_owner, 0o700) == home_id, 'refusing to remove changed HOME')
                if home_owner == uid:
                    require(pwd.getpwuid(uid).pw_name == name and pwd.getpwnam(name).pw_dir == str(home),
                            'account or HOME mapping changed')
                    run(SUDO + ['/bin/rmdir', str(home)])
                run(SUDO + DSCL + ['-delete', record])
                require(name not in run(DSCL + ['-list', '/Users']).splitlines(), 'account still present')
            if home.exists():
                require(pin(home, runner, 0o700) == home_id, 'unexpected HOME')
                home.rmdir()
            for path in (script, binary):
                path.unlink(missing_ok=True)
            stage.rmdir()
            print('cleanup: temporary account, private HOME and staged files absent')
    require(not CANCEL, 'runner cancelled')


def terminal_self_test():
    # No forkpty, sudo, login or real signals. Simulate a wrapper which ignores
    # TERM, a missing EOF, and a reaped child whose PID must never be reused.
    from contextlib import redirect_stderr, redirect_stdout
    from io import StringIO
    from unittest.mock import patch

    class FakeTerminal(Terminal):
        def __init__(self, mode):
            super().__init__(None, os.open(os.devnull, os.O_RDONLY))
            self.mode = mode
            self.sent = []

        def send(self, sig):
            self.sent.append(sig)
            if self.mode == 'denied':
                raise PermissionError('synthetic denial')

        def poll(self, discard=False):
            if self.mode == 'normal':
                self.data.extend((EMPTY + '\n' + END + '\n').encode())
                self.status, self.eof = 0, True
            elif self.mode == 'missing EOF':
                self.status = 256
            elif not discard:
                raise RuntimeError('excessive login output')
            elif signal.SIGKILL in self.sent and self.mode != 'denied':
                self.status, self.eof = 9, True

    with patch.object(os, 'kill') as kill:
        wrapper = Terminal(12345, None)
        with patch.object(os, 'waitpid', side_effect=ChildProcessError()):
            try:
                wrapper.send(signal.SIGTERM)
            except ChildProcessError:
                pass
            else:
                raise AssertionError('lost login identity accepted')
        with patch.object(os, 'waitpid', return_value=(12345, 256)):
            wrapper.send(signal.SIGKILL)
        require(wrapper.status == 256 and not wrapper.complete(), 'exit mistaken for terminal EOF')
        kill.assert_not_called()

    for mode in ('normal', 'timeout', 'cancel', 'overflow', 'missing EOF', 'denied'):
        fake = FakeTerminal(mode)
        log = StringIO()
        with redirect_stderr(log), redirect_stdout(log), patch.object(time, 'monotonic', side_effect=range(100)), \
                patch.dict(globals(), CANCEL=int(mode == 'cancel')):
            try:
                result = fake.collect(0 if mode == 'timeout' else 5)
            except RuntimeError as exc:
                expected = {'timeout': 'login timed out', 'cancel': 'login cancelled',
                            'missing EOF': 'login timed out'}.get(mode, 'excessive login output')
                require(str(exc) == expected and mode != 'normal', 'primary terminal failure lost')
            else:
                require(mode == 'normal' and receipts(*result) == (True, True), 'unexpected terminal success')
        expected_signals = [] if mode in ('normal', 'missing EOF') else [signal.SIGTERM, signal.SIGKILL]
        require(fake.sent == expected_signals, 'incorrect login escalation')
        require(fake.complete() == (mode not in ('missing EOF', 'denied')), 'incorrect terminal evidence')
        if not fake.complete():
            require('VM disposal required' in log.getvalue() and 'recovery failed' in log.getvalue(),
                    'missing recovery evidence')


def self_test():
    def rejected(function, *args):
        try:
            function(*args)
        except RuntimeError:
            return
        raise AssertionError('unsafe input accepted')

    good = [123456, 501, (501, 300), (123456, 301), 123456, 123456, {20}]
    identity(*good)
    for index, value in [(0, 0), (1, 123456), (2, (123456, 300)), (3, (501, 301)),
                         (3, (123456, 300)), (3, (123456, 0)), (4, 501), (5, 0), (6, {80})]:
        bad = good.copy()
        bad[index] = value
        rejected(identity, *bad)
    report = 'test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'
    receipt = 'test ' + CASE + ' ... fixture\n' + DONE + '\n' + report
    require_success(receipt)
    for text in (report, DONE, DONE + '\n' + report, receipt.replace(CASE, 'other'),
                 receipt.replace('1 passed', '0 passed'), receipt + '\n' + DONE):
        rejected(require_success, text)
    for status in (None, 0, 256):
        for size in range(5):
            for markers in itertools.product((EMPTY, NO_WRITER, END), repeat=size):
                expected = {(0, (EMPTY, END)): (True, True),
                            (256, (EMPTY,)): (True, False),
                            (256, (NO_WRITER,)): (True, False)}.get((status, markers), (False, False))
                require(receipts(status, ['diagnostic', *markers]) == expected, 'incorrect receipt gate')
    terminal_self_test()
    dummy = {'reason': 'compiler-artifact', 'target': {'kind': ['test'], 'name': 'native_credential_smoke'},
             'profile': {'test': True}, 'executable': '/synthetic/native_credential_smoke-000'}
    rejected(artifact, [])
    rejected(artifact, [dummy, dummy])
    require(str(artifact([dummy])) == dummy['executable'], 'artifact mismatch')
    with tempfile.TemporaryDirectory() as root:
        path = Path(root).resolve()
        pin(path, os.getuid(), 0o700)
        alias = path / 'alias'
        alias.symlink_to(path)
        rejected(pin, alias, os.getuid(), 0o700)
    code, text = supervised([sys.executable, '-IB', '-c', f'print({receipt!r})'])
    require(code == 0, 'synthetic child failed')
    require_success(text)
    rejected(require_success, supervised([sys.executable, '-IB', '-c', 'pass'])[1])
    from contextlib import redirect_stderr
    from io import StringIO
    with redirect_stderr(StringIO()):
        rejected(supervised, [sys.executable, '-IB', '-c', 'import time; time.sleep(10)'], 0.1)
    print('self-test: identity, directory, executable, process group, EOF, terminal recovery and 363 receipt cases passed')


if __name__ == '__main__':
    os.umask(0o077)
    for sig in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, cancel)
    if sys.argv[1:] == ['--self-test']:
        self_test()
    elif sys.argv[1:] == ['--hosted']:
        hosted()
    elif sys.argv[1:2] == ['--inside']:
        try:
            inside()
        except Exception:
            if not WRITER_STARTED:
                print(NO_WRITER, flush=True)
            raise
    else:
        raise SystemExit('explicit mode required')
