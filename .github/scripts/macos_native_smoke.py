"""Hosted macOS only. Never run this script or the test executable as root."""

from contextlib import ExitStack, contextmanager, redirect_stderr
import ctypes
import itertools
import errno
import json
import os
from pathlib import Path
import pwd
import secrets
import select
import shlex
import termios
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
READY = 'clicky: identity verified'
REFUSED = 'clicky: expected identity refusal'
PHASES = ('--zero', '--nonzero', '--refuse', '--inside')
EXPECTED = ('zero=0:ready', 'nonzero=37:ready', 'refuse=1:refused', 'inside=0:complete')
PREFIX = 'CLICKY8:'
PREFLIGHT = 'PREFLIGHT8:'


# Observation only. Neither receipt parser nor the preflight gate consumes these
# fields. No exception text, raw process output or supplied labels cross the PTY.
# Insertion order is the creation order, including in the pinned bootstrap arguments.
LIBRARY_CHILDREN = {'Keychains': 'keys', 'Preferences': 'prefs', 'Caches': 'caches'}
LIBRARY_MODES = {'library': 0o700, 'keys': 0o700, 'prefs': 0o500, 'caches': 0o700}
LIBRARY_STAGES = tuple(f'{label}-{check}' for label in LIBRARY_MODES
                       for check in ('type', 'owner', 'mode', 'path', 'pin')) + tuple(
                           f'{label}-nonempty' for label in LIBRARY_CHILDREN.values())
LOGIN_STAGES = ('account', 'identity', 'account-map', 'membership', 'login-pin', 'test-pin',
                'audit-read', 'audit-match', 'login-extra', 'library-unknown',
                'login-metadata', 'login-changed') + LIBRARY_STAGES
INNER_STAGES = LOGIN_STAGES + ('unknown', 'test-empty', 'probe', 'setup', 'writer',
                'native-exit', 'crud-proof', 'cleanup', 'complete')
SUPERVISOR_STAGES = LOGIN_STAGES + ('test-empty', 'profile', 'login-clean', 'preflight', 'launch', 'receipt',
                                   'sequence', 'complete')
FAULTS = ('none', 'unknown', 'cancelled', 'check', 'timeout', 'os-error', 'subprocess', 'invalid-output', 'unexpected')
CLEANUPS = ('unknown', 'not-started', 'withheld', 'failed', 'removed', 'dir-pin',
            'keys-rmdir', 'library-rmdir', 'tmp-rmdir', 'test-extra')
MISSING = ('unknown', '-', 'unknown', 'unknown', 'unknown', 'unknown', 'unknown')


def fault(exc):
    for kind, label in ((subprocess.TimeoutExpired, 'timeout'), (TimeoutError, 'timeout'),
                        (OSError, 'os-error'), (subprocess.SubprocessError, 'subprocess'),
                        (RuntimeError, 'check'), (ValueError, 'invalid-output')):
        if isinstance(exc, kind):
            return label
    return 'unexpected'


def exit_field(value):
    return str(value) if type(value) is int and -127 <= value <= 255 else '-'


def valid_exit(value):
    return value == '-' or (len(value) <= 4 and value.lstrip('-').isdigit()
                            and value.count('-') <= 1 and value.isascii() and exit_field(int(value)) == value)


def parse_detail(data):
    if len(data) > 96 or not data.isascii():
        return MISSING
    parts = data.decode('ascii').split('|')
    if (len(parts) == 7 and parts[0] in INNER_STAGES and valid_exit(parts[1])
            and parts[2] in FAULTS and parts[3] in CLEANUPS
            and parts[4] in ('unknown', 'absent', 'live', 'failed')
            and parts[5] in ('unknown', 'confirmed', 'missing', 'failed')
            and parts[6] in ('unknown', 'ok', 'limit', 'failed')):
        return tuple(parts)
    return MISSING


class InnerDiagnostic:
    def __init__(self):
        self.stage = 'account'
        self.native_exit = '-'
        self.first = 'none'
        self.cleanup = 'not-started'
        self.group = self.eof = self.output = 'unknown'

    def observe_exit(self, code):
        if code is not None and self.native_exit == '-':
            self.native_exit = exit_field(code)
            if code and self.first == 'none':
                self.stage, self.first = 'native-exit', 'check'

    def encode(self):
        return '|'.join((self.stage, self.native_exit, self.first, self.cleanup,
                         self.group, self.eof, self.output)).encode('ascii')


class Observation:
    def __init__(self):
        self.phase = 'session'
        self.stage = 'account'
        self.code = None
        self.detail = MISSING
        self.error = 'none'

    def frame(self, nonce):
        return '|'.join(('DIAG8', nonce, self.phase, exit_field(self.code), *self.detail, self.stage, self.error))


def display_diagnostic(data, nonce):
    # At most one short, exact, run-bound record. Never log even a prefix of
    # malformed input. Records are advisory even if the wrapper exited zero.
    prefix = b'DIAG8|'
    frames = [line for line in data.splitlines() if line.startswith(prefix)]
    if len(frames) != 1 or len(frames[0]) > 192 or not frames[0].isascii():
        return
    parts = frames[0].decode('ascii').split('|')
    if (len(parts) != 13 or parts[1] != nonce or parts[2] not in ('session', 'zero', 'nonzero', 'refuse', 'inside')
            or not valid_exit(parts[3]) or parts[-2] not in SUPERVISOR_STAGES or parts[-1] not in FAULTS):
        return
    detail = parse_detail('|'.join(parts[4:-2]).encode('ascii'))
    if detail != tuple(parts[4:-2]):
        return
    print(f'diagnostic phase={parts[2]} inner_exit={parts[3]} stage={detail[0]} native_exit={detail[1]} '
          f'first={detail[2]} cleanup={detail[3]} group={detail[4]} eof={detail[5]} '
          f'output={detail[6]} supervisor={parts[-2]} error={parts[-1]}', flush=True)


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


def audit_identity(uid, runner, runner_audit, current):
    auid, session = current
    require(100000 <= uid < 1000000 and auid == uid
            and runner > 0 and uid not in (runner, runner_audit[0])
            and 0 < session < 0xffffffff and session != runner_audit[1]
            and runner_audit[1] not in (0, 0xffffffff), 'unverified audit identity')


def identity(uid, runner, runner_audit, current, real, effective, groups):
    audit_identity(uid, runner, runner_audit, current)
    require(real == effective == uid and not {0, 80}.intersection(groups), 'unverified login identity')


def pin(path, uid, mode):
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == uid
            and stat.S_IMODE(info.st_mode) == mode and path.resolve(strict=True) == path,
            'unexpected private directory')
    return f'{info.st_dev}:{info.st_ino}'


def run(args):
    return subprocess.run(args, env=CLEAN, cwd='/', stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=15, check=True).stdout.strip()


def require_success(output):
    lines = output.splitlines()
    require(lines.count(DONE) == 1 and sum(line.startswith('test ' + CASE + ' ...') for line in lines) == 1
            and sum(line.startswith('test result: ok. 1 passed; 0 failed; 0 ignored;') for line in lines) == 1,
            'missing exact native test success or CRUD receipt')


def supervised(args, timeout=90, *, detail=None, cwd=None):
    detail = detail or InnerDiagnostic()
    # Only the unprivileged new user can launch this writer. Require both its
    # process group and every holder of the inherited pipe to be gone.
    reader, writer = os.pipe()
    with os.fdopen(reader, 'rb', buffering=0) as lifetime, tempfile.TemporaryFile() as output:
        try:
            child = subprocess.Popen(args, cwd=cwd, start_new_session=True, pass_fds=(writer,),
                                     stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT)
        finally:
            os.close(writer)
        deadline = time.monotonic() + timeout
        try:
            while True:
                code = child.poll()
                detail.observe_exit(code)
                if code is not None:
                    break
                if CANCEL or time.monotonic() >= deadline:
                    detail.first = 'cancelled' if CANCEL else 'timeout'
                    raise RuntimeError('native writer cancelled or timed out')
                time.sleep(0.05)
        except Exception as exc:
            if detail.first == 'none':
                detail.first = fault(exc)
            raise
        finally:
            try:
                with cleanup_evidence('native process group recovery'):
                    detail.group = 'failed'
                    try:
                        os.killpg(child.pid, 0)
                    except ProcessLookupError:
                        detail.group = 'absent'
                    else:
                        for sig in (signal.SIGTERM, signal.SIGKILL):
                            # Reap before probing again. Darwin can return EPERM for
                            # a group containing only an unreaped zombie.
                            detail.observe_exit(child.poll())
                            try:
                                os.killpg(child.pid, sig)
                            except ProcessLookupError:
                                break
                            try:
                                detail.observe_exit(child.wait(timeout=0.5))
                            except subprocess.TimeoutExpired:
                                continue
                        detail.observe_exit(child.wait(timeout=3))
                        detail.group = 'live'
                        raise RuntimeError('unexpected live native process group; cleanup withheld')
            finally:
                # An EOF is independent evidence, even when recovery failed.
                # Never let a secondary failure replace a pending exception.
                with cleanup_evidence('native writer EOF'):
                    detail.eof = 'failed'
                    if not select.select([lifetime], [], [], 3)[0] or lifetime.read(1) != b'':
                        detail.eof = 'missing'
                        raise RuntimeError('native writer EOF not confirmed')
                    detail.eof = 'confirmed'
        detail.output = 'failed'
        output.seek(0)
        raw = output.read(65537)
        if len(raw) > 65536:
            detail.output = 'limit'
            raise RuntimeError('excessive test output')
        detail.output = 'ok'
        return child.returncode, raw.decode('utf-8', errors='replace')


def library_pin(path, uid, label, diagnostic):
    # Labels come only from the fixed allowlist, never from directory names.
    diagnostic.stage = label + '-type'
    info = path.lstat()
    require(stat.S_ISDIR(info.st_mode), 'not a directory')
    diagnostic.stage = label + '-owner'
    require(info.st_uid == uid, 'wrong owner')
    diagnostic.stage = label + '-mode'
    require(stat.S_IMODE(info.st_mode) == LIBRARY_MODES[label], 'wrong permissions')
    diagnostic.stage = label + '-path'
    require(path.resolve(strict=True) == path, 'noncanonical directory')
    return f'{info.st_dev}:{info.st_ino}'


def login_state(home, uid, home_id, diagnostic, directory_ids):
    library_id, *child_ids = directory_ids
    require(len(child_ids) == len(LIBRARY_CHILDREN), 'incomplete library pins')
    # Library was freshly created and pinned before account ownership transfer.
    # Recognize only empty system directories and canonical default encoding
    # metadata. Never traverse a link or read any entry in a store directory.
    diagnostic.stage = 'login-pin'
    require(pin(home, uid, 0o700) == home_id, 'login directory changed')
    state = {}
    diagnostic.stage = 'login-extra'
    for entry in home.iterdir():
        diagnostic.stage = 'login-extra'
        if entry.name == '.CFUserTextEncoding':
            diagnostic.stage = 'login-metadata'
            info = entry.lstat()
            require(stat.S_ISREG(info.st_mode) and info.st_uid == uid and info.st_nlink == 1
                    and stat.S_IMODE(info.st_mode) in (0o600, 0o644) and info.st_size <= 16,
                    'untrusted encoding metadata')
            with os.fdopen(os.open(entry, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), 'rb') as stream:
                require(os.path.samestat(info, os.fstat(stream.fileno())) and stream.read(17) in
                        (b'0:0', b'0:0\n', b'0x0:0x0', b'0x0:0x0\n'), 'unknown encoding metadata')
            state[entry] = (info.st_dev, info.st_ino, info.st_ctime_ns)
            continue
        require(entry.name == 'Library', 'unexpected login entry')
        state[entry] = library_pin(entry, uid, 'library', diagnostic)
        diagnostic.stage = 'library-pin'
        require(state[entry] == library_id, 'replaced login library')
        diagnostic.stage = 'library-unknown'
        names = {path.name for path in entry.iterdir()}
        require(names <= LIBRARY_CHILDREN.keys(), 'unexpected library entry')
        for (name, label), expected in zip(LIBRARY_CHILDREN.items(), child_ids):
            diagnostic.stage = label + '-pin'
            require(name in names, 'missing login directory')
            directory = entry / name
            state[directory] = library_pin(directory, uid, label, diagnostic)
            diagnostic.stage = label + '-pin'
            require(state[directory] == expected, 'replaced login directory')
            diagnostic.stage = label + '-nonempty'
            require(not any(directory.iterdir()), 'nonempty login library')
    diagnostic.stage = 'library-pin'
    require(state.get(home / 'Library') == library_id, 'missing login library')
    return state


def check_account(args, diagnostic):
    require(sys.platform == 'darwin' and os.environ.get('CLICKY_TRUSTED_PR') == 'true'
            and os.environ.get('RUNNER_ENVIRONMENT') == 'github-hosted'
            and os.environ.get('GITHUB_ACTIONS') == 'true' and not CANCEL, 'untrusted login')
    uid, runner, auid, session = map(int, args[:4])
    name, login_id, test_id, executable, *directory_ids = args[4:]
    require(len(directory_ids) == len(LIBRARY_MODES), 'invalid directory pins')
    login = Path(os.environ['HOME'])
    home = login.parent / ('clicky-native-home.' + name)
    require(login.parent.parent == Path('/private/tmp') and login.parent.name.startswith('clicky-session.')
            and login.name == 'clicky-login-home.' + name and Path(executable).parent == login.parent
            and Path(executable).name.startswith('native_credential_smoke-'), 'invalid staging paths')
    diagnostic.stage = 'identity'
    groups = {*os.getgroups(), os.getgid(), os.getegid()}
    require(100000 <= uid < 1000000 and uid == os.getuid() == os.geteuid() and uid != runner
            and not {0, 80}.intersection(groups), 'wrong account for supervision')
    diagnostic.stage = 'account-map'
    account = pwd.getpwuid(uid)
    require(os.isatty(0) and account.pw_name == name and account.pw_gid == 20
            and account.pw_dir == str(login) and Path.cwd() == login, 'login account mapping changed')
    diagnostic.stage = 'membership'
    require(run(['/usr/bin/dsmemberutil', 'checkmembership', '-U', name, '-G', 'admin'])
            == 'user is not a member of the group', 'unconfirmed membership')
    diagnostic.stage = 'login-pin'
    require(pin(login, uid, 0o700) == login_id, 'unexpected login directory')
    diagnostic.stage = 'test-pin'
    require(test_id != login_id and pin(home, uid, 0o700) == test_id, 'unexpected test HOME')
    return uid, runner, (auid, session), login, login_id, home, test_id, executable, tuple(directory_ids), groups


def checked_audit(diagnostic, expected=None):
    diagnostic.stage = 'audit-read'
    current = audit()
    diagnostic.stage = 'audit-match'
    require(expected is None or current == expected, 'audit session changed')
    return current


def verified_account(args, diagnostic, expected=None):
    account = check_account(args, diagnostic)
    uid, runner, baseline, *_, groups = account
    current = checked_audit(diagnostic, expected)
    diagnostic.stage = 'identity'
    identity(uid, runner, baseline, current, os.getuid(), os.geteuid(), groups)
    return account, current


def inside(detail):
    account, current = verified_account(sys.argv[4:], detail, tuple(map(int, sys.argv[2:4])))
    uid, _, _, login, login_id, home, _, _, directory_ids, _ = account
    login_state(login, uid, login_id, detail, directory_ids)
    detail.stage = 'test-empty'
    require(not any(home.iterdir()), 'reused test HOME')
    # An early identity or directory failure cannot attest safe removal.
    try:
        checked_phase(detail, account, current)
    except Exception:
        if not WRITER_STARTED:
            print(NO_WRITER, flush=True)
        raise


def checked_phase(detail, account, current):
    global WRITER_STARTED
    uid, runner, baseline, _, _, home, home_id, executable, _, groups = account
    mode = sys.argv[1]
    detail.stage = 'probe'
    if mode in ('--zero', '--nonzero'):
        print(READY, flush=True)
        raise SystemExit(0 if mode == '--zero' else 37)
    if mode == '--refuse':
        try:
            identity(uid, uid, baseline, current, os.getuid(), os.geteuid(), groups)
        except RuntimeError:
            print(REFUSED, flush=True)
            raise
        raise RuntimeError('identity gate accepted runner UID')
    require(mode == '--inside', 'unexpected writer mode')
    detail.stage = 'setup'
    session = baseline[1]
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
        detail.stage, detail.cleanup = 'writer', 'withheld'
        code, text = supervised([executable, '--exact', CASE, '--nocapture', '--test-threads=1', '--color', 'never'],
                                detail=detail, cwd=home)
        detail.stage = 'native-exit'
        safe = True
        require(code == 0 and not CANCEL, 'native test failed')
        detail.stage = 'crud-proof'
        require_success(text)
    finally:
        primary = sys.exc_info()[1]
        if primary is not None and detail.first == 'none':
            detail.first = fault(primary)
        with cleanup_evidence('private directory cleanup'):
            if safe:
                if primary is None:
                    detail.stage = 'cleanup'
                detail.cleanup = 'failed'
                require(pin(home, uid, 0o700) == home_id, 'HOME changed')
                for path, expected in reversed(list(dirs.items())):
                    detail.cleanup = 'dir-pin'
                    require(pin(path, uid, 0o700) == expected, 'fixture directory changed')
                    detail.cleanup = {keys: 'keys-rmdir', library: 'library-rmdir', tmp: 'tmp-rmdir'}[path]
                    path.rmdir()
                detail.cleanup = 'test-extra'
                require(not any(home.iterdir()), 'unexpected HOME contents')
                detail.cleanup = 'removed'
                if WRITER_STARTED:
                    print(EMPTY, flush=True)
    detail.stage = 'complete'
    print(END, flush=True)


@contextmanager
def cleanup_evidence(stage):
    # A failed recovery must not mask the reason we entered the finally block.
    original = sys.exc_info()[1]
    try:
        yield
    except Exception as exc:
        print(f'{stage} failed: {fault(exc)}', file=sys.stderr, flush=True)
        if original is None:
            raise


class Terminal:
    def __init__(self, pid, master, prompts=(), secret=None, gate=None):
        self.gate = gate
        self.permitted = False
        self.prompts = list(prompts)
        self.secret = secret
        self.prompt_start = 0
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
                if self.secret:
                    self.answer()

    def answer(self):
        # No raw terminal bytes are ever logged. Only answer the expected
        # prompt, once, while the system utility itself has disabled echo.
        require(self.secret not in self.data, 'unexpected terminal echo')
        if self.gate and PREFLIGHT.encode() in self.data:
            require(not self.prompts, 'missing normal authentication')
            if self.data.endswith(b'\n'):
                lines = self.data.decode('ascii', errors='replace').splitlines()
                requests = [line for line in lines if PREFLIGHT in line]
                require(len(requests) == 1, 'duplicate preflight')
                if not self.permitted:
                    require(not self.eof and self.status is None and not CANCEL and not any(PREFIX in line for line in lines),
                            'late preflight')
                    response = permission(requests[0], *self.gate)
                    require(os.write(self.master, response) == len(response), 'short preflight reply')
                    self.permitted = True
            return
        if not self.prompts or not self.data:
            return
        pending = self.data[self.prompt_start:].strip().splitlines()
        if not pending or pending[-1].strip().lower() != self.prompts[0]:
            return
        require(not self.eof and self.status is None and not CANCEL
                and not termios.tcgetattr(self.master)[3] & termios.ECHO, 'unsafe terminal prompt')
        require(os.write(self.master, self.secret + b'\n') == len(self.secret) + 1, 'short terminal input')
        self.prompts.pop(0)
        self.prompt_start = len(self.data)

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
                    print(f'login recovery poll failed: {fault(exc)}', file=sys.stderr)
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
            require(not self.prompts, 'authentication prompt sequence incomplete')
            require(not self.gate or self.permitted or PREFLIGHT.encode() not in self.data,
                    'preflight was never authorized')
            return self.status, self.data.decode('utf8', errors='replace').splitlines()
        except BaseException:
            with cleanup_evidence('bounded login recovery'):
                self.stop()
            print('native writer receipt unavailable; VM disposal required', file=sys.stderr)
            raise
        finally:
            if self.gate:
                try:
                    display_diagnostic(self.data, self.gate[0])
                except OSError:
                    pass
            stage = 'account initialization' if self.secret and not self.gate else 'login'
            print(f'{stage} waitpid={self.status} terminal_eof={self.eof}', flush=True)
            with cleanup_evidence('close terminal'):
                os.close(self.master)


def terminal_command(args, prompts, secret, timeout, gate=None):
    # forkpty gives login a controlling terminal with no network listener.
    pid, master = os.forkpty()
    if pid == 0:
        try:
            os.chdir('/')
            os.execve(args[0], args, CLEAN)
        finally:
            os._exit(127)
    return Terminal(pid, master, prompts, secret, gate).collect(timeout)


def receipts(status, lines):
    # Only after waitpid AND terminal EOF. Non-protocol diagnostic lines are
    # allowed, but every protocol marker must match the exact exit path.
    markers = [line for line in lines if line in (EMPTY, END, NO_WRITER)]
    success = status == 0 and markers == [EMPTY, END]
    refused = status is not None and status != 0 and markers in ([EMPTY], [NO_WRITER])
    return success or refused, success


def permission(line, nonce, uid, runner, baseline):
    parts = line.split(':', 5)
    require(len(parts) == 6 and parts[:3] == [PREFLIGHT[:-1], nonce, str(uid)]
            and parts[3] == str(uid) and parts[4].isdecimal() and len(parts[4]) <= 10
            and parts[5] == ','.join(EXPECTED[:-1]), 'invalid preflight')
    audit_identity(uid, runner, baseline, (int(parts[3]), int(parts[4])))
    return f'proceed-{nonce}\n'.encode('ascii')


def inner_main():
    detail = InnerDiagnostic()
    try:
        # Reserve stderr for one bounded record. Never send traceback, path,
        # exception data, or native text to the supervisor.
        with open(os.devnull, 'w') as sink, redirect_stderr(sink):
            inside(detail)
    except Exception as exc:
        if detail.first == 'none':
            detail.first = fault(exc)
        raise SystemExit(1) from None
    finally:
        try:
            os.write(2, detail.encode())
        except OSError:
            pass  # Telemetry cannot change the process exit or writer receipt.


def observe_child(command, timeout, launch, observation):
    # Keep the diagnostic channel separate from stdout. Never buffer an
    # arbitrary stderr stream, wait for inherited writers or parse free text.
    reader, writer = os.pipe()
    try:
        try:
            os.set_blocking(reader, False)
            os.set_blocking(writer, False)
            result = launch(command, stdout=subprocess.PIPE, stderr=writer, timeout=timeout, check=False)
            observation.code = result.returncode
        finally:
            os.close(writer)
        try:
            observation.detail = parse_detail(os.read(reader, 97))
        except OSError:
            observation.detail = MISSING
        return result
    finally:
        os.close(reader)


def supervise(args, current, launch, authorize, observation=None):
    # The inner process never receives the run nonce. Its stderr and stdout
    # are private pipes, not the PTY control channel. Use observed exit codes.
    observation = observation or Observation()
    outcomes = []
    for mode, expected in zip(PHASES, EXPECTED):
        observation.phase = mode[2:]
        observation.code, observation.detail = None, MISSING
        checked_audit(observation, current)
        require(not CANCEL, 'supervisor cancelled')
        if mode == '--inside':
            require(tuple(outcomes) == EXPECTED[:-1], 'unverified preflight')
            observation.stage = 'preflight'
            authorize(','.join(outcomes))
            checked_audit(observation, current)
            require(not CANCEL, 'cancelled after preflight')
        observation.stage = 'launch'
        result = observe_child([sys.executable, '-IB', __file__, mode, *map(str, current), *args],
                               115 if mode == '--inside' else 20, launch, observation)
        checked_audit(observation, current)
        observation.stage = 'receipt'
        require(not CANCEL and len(result.stdout) < 4096,
                'unconfirmed inner process')
        lines = result.stdout.decode('ascii', errors='replace').splitlines()
        code = result.returncode
        if lines == [READY] and mode in ('--zero', '--nonzero'):
            label = 'ready'
        elif lines == [REFUSED, NO_WRITER] and mode == '--refuse' and code == 1:
            label = 'refused'
        elif lines == [NO_WRITER] and code == 1:
            label = 'no-writer'
        elif mode == '--inside' and lines in ([EMPTY], [EMPTY, END]):
            safe, success = receipts(code, lines)
            require(safe and code in (0, 1), 'incomplete writer receipt')
            label = 'complete' if success else 'empty'
        else:
            raise RuntimeError('missing or conflicting inner receipt')
        observed = f'{mode[2:]}={code}:{label}'
        outcomes.append(observed)
        if observed != expected:
            observation.stage = 'sequence'
            break
        observation.stage = 'complete'
    return ','.join(outcomes)


def session_main():
    observation = Observation()
    nonce, profile_id, *args = sys.argv[2:]
    try:
        run_session(nonce, profile_id, args, observation)
    except Exception as exc:
        observation.error = fault(exc)
        raise SystemExit(1) from None
    finally:
        # Independent of the preflight and final control frames, including
        # when the supervisor fails before any receipt can be emitted.
        try:
            print('\n' + observation.frame(nonce), flush=True)
        except OSError:
            pass


def classify_steps(steps):
    # Invalid order, omission or duplication must abort before any removal.
    success = steps == EXPECTED
    refused = any(steps == EXPECTED[:i] + (f'{mode[2:]}=1:no-writer',)
                  for i, mode in enumerate(PHASES))
    failed_clean = steps == EXPECTED[:-1] + ('inside=1:empty',)
    require(success or refused or failed_clean, 'invalid session sequence')
    return success


def run_session(nonce, profile_id, args, observation):
    account, current = verified_account(args, observation)
    uid, runner, _, home, home_id, test_home, test_id, _, directory_ids, _ = account
    observation.stage = 'profile'
    profile = home / '.profile'
    info = profile.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == runner and info.st_nlink == 1
            and stat.S_IMODE(info.st_mode) == 0o444 and f'{info.st_dev}:{info.st_ino}' == profile_id,
            'unexpected login profile')
    profile.unlink()
    initial = login_state(home, uid, home_id, observation, directory_ids)

    def unchanged():
        observation.stage = 'test-pin'
        require(pin(test_home, uid, 0o700) == test_id, 'test HOME changed')
        state = login_state(home, uid, home_id, observation, directory_ids)
        observation.stage = 'login-changed'
        require(state == initial, 'login state changed')

    def authorize(trace):
        unchanged()
        observation.stage = 'preflight'
        print(f'\n{PREFLIGHT}{nonce}:{uid}:{current[0]}:{current[1]}:{trace}', flush=True)
        require(select.select([sys.stdin], [], [], 10)[0]
                and sys.stdin.buffer.readline(128) == f'proceed-{nonce}\n'.encode('ascii'),
                'runner did not confirm preflight')

    outcomes = supervise(args, current, subprocess.run, authorize, observation)
    observation.stage = 'sequence'
    success = classify_steps(tuple(outcomes.split(',')))
    # supervise has waited for each child and validated its stdout. A failed
    # phase may clean up only after NO_WRITER or confirmed writer group + EOF.
    confirmed, _ = verified_account(args, observation, current)
    require(not CANCEL and confirmed == account, 'login identity changed')
    unchanged()
    observation.stage = 'test-empty'
    require(not any(test_home.iterdir()), 'test HOME not empty')
    observation.stage = 'login-clean'
    for entry in reversed(initial):
        require(not CANCEL and pin(home, uid, 0o700) == home_id, 'changed login directory')
        if entry.name == '.CFUserTextEncoding':
            info = entry.lstat()
            require(initial[entry] == (info.st_dev, info.st_ino, info.st_ctime_ns), 'replaced metadata')
            entry.unlink()
        else:
            mode = LIBRARY_MODES['library' if entry == home / 'Library' else LIBRARY_CHILDREN[entry.name]]
            require(pin(entry, uid, mode) == initial[entry], 'replaced system directory')
            entry.rmdir()
    require(pin(home, uid, 0o700) == home_id and not any(home.iterdir()), 'login directory not empty')
    observation.stage = 'complete' if success else 'sequence'
    print(f'\n{PREFIX}{nonce}:{uid}:{current[0]}:{current[1]}:{outcomes}', flush=True)


def session_result(status, lines, nonce, uid, runner, baseline):
    # collect() has already confirmed waitpid and PTY EOF. PAM may return 0
    # after a failing child, so it can veto success but never establish it.
    frames = [line for line in lines if PREFIX in line]
    require(status == 0 and len(frames) == 1 and frames[0].startswith(f'{PREFIX}{nonce}:{uid}:'),
            'unconfirmed login wrapper or run binding')
    try:
        _, _, _, auid, session, trace = frames[0].split(':', 5)
    except ValueError:
        raise RuntimeError('malformed run receipt') from None
    require(all(v.isascii() and v.isdecimal() and len(v) <= 10 for v in (auid, session)),
            'invalid audit receipt')
    current = int(auid), int(session)
    steps = tuple(trace.split(','))
    records = [line for line in lines if PREFIX in line or PREFLIGHT in line]
    preflight = f'{PREFLIGHT}{nonce}:{uid}:{auid}:{session}:' + ','.join(EXPECTED[:-1])
    require(records == ([preflight, frames[0]] if len(steps) == 4 else [frames[0]]),
            'missing or conflicting preflight')
    success = classify_steps(steps)
    audit_identity(uid, runner, baseline, current)
    print(f'login uid={uid} audit={current} runner={runner} runner_audit={baseline} inner={trace}', flush=True)
    return True, success


def artifact(records):
    paths = [Path(r['executable']) for r in records if r.get('reason') == 'compiler-artifact'
             and r['target']['name'] == 'native_credential_smoke' and r['target']['kind'] == ['test']
             and r['profile']['test'] and r.get('executable')]
    require(len(paths) == 1 and paths[0].name.startswith('native_credential_smoke-'),
            'missing or ambiguous native test executable')
    return paths[0]


def account_matches(record, guid):
    return run(DSCL + ['-read', record, 'GeneratedUID']) == 'GeneratedUID: ' + guid


def bootstrap_profile(home, nonce, args):
    # login without -f only starts the account's configured login shell. No
    # commands are typed into that shell or installed in a system profile.
    profile = home / '.profile'
    meta = None
    try:
        with profile.open('x', encoding='ascii') as output:
            meta = os.fstat(output.fileno())
            command = ['/usr/bin/env', '-i', 'HOME=' + str(home), 'PATH=' + CLEAN['PATH'], 'LC_ALL=C',
                       'GITHUB_ACTIONS=true', 'RUNNER_ENVIRONMENT=github-hosted', 'CLICKY_TRUSTED_PR=true',
                       '/usr/bin/python3', '-IB', str(home.parent / 'session.py'), '--session', nonce,
                       f'{meta.st_dev}:{meta.st_ino}', *args]
            uid = int(args[0])
            output.write('set +x\nunset HISTFILE\n')
            output.write(f'test "$(/usr/bin/id -ru)" = {uid} && test "$(/usr/bin/id -u)" = {uid} || exit 1\n')
            output.write('exec ' + shlex.join(command) + '\nexit 1\n')
            os.fchmod(output.fileno(), 0o444)
    except Exception:
        if meta is not None:
            with cleanup_evidence('partial profile initialization'):
                require(os.path.samestat(profile.lstat(), meta), 'changed partial profile')
                profile.unlink()
        raise
    return meta


def authenticate(name, uid, record, guid, home, home_id, gate):
    def fresh_account():
        account = pwd.getpwnam(name)
        require(not CANCEL and record == '/Users/' + name and account_matches(record, guid)
                and account.pw_uid == uid and pwd.getpwuid(uid).pw_name == name
                and account.pw_dir == str(home) and account.pw_gid == 20 and account.pw_shell == '/bin/sh'
                and pin(home, uid, 0o700) == home_id, 'new account binding lost')

    fresh_account()
    secret = bytearray(b'Aa7!' + secrets.token_hex(28).encode('ascii'))
    try:
        status, _ = terminal_command(SUDO + ['/usr/bin/passwd', '-i', 'opendirectory', '-l', '/Local/Default', name],
                                     (b'new password:', b'retype new password:'), secret, 30)
        require(status == 0, 'synthetic account initialization failed')
        fresh_account()
        # Normal local authentication, with no sudo, preauthentication flag,
        # program argument, inherited runner environment or network listener.
        return terminal_command(['/usr/bin/login', '-q', name], (b'password:',), secret, 210, gate)
    finally:
        secret[:] = bytes(len(secret))


def new_private_home(path, runner, pins):
    return new_directory(path, runner, pins)[0]


def new_directory(path, runner, pins, mode=0o700):
    path.mkdir(mode=mode)
    expected = pin(path, runner, mode)
    try:
        # Keep each inode allocated through the final removal checks.
        fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        pins.callback(os.close, fd)
        info = os.fstat(fd)
        require(f'{info.st_dev}:{info.st_ino}' == expected and pin(path, runner, mode) == expected
                and not any(path.iterdir()), 'unexpected new directory')
        return expected, fd
    except Exception:
        with cleanup_evidence('partial directory initialization'):
            require(pin(path, runner, mode) == expected, 'changed partial directory')
            path.rmdir()
        raise


@contextmanager
def cleanup_step(step):
    try:
        yield
    except Exception as exc:
        code = exit_field(exc.returncode) if isinstance(exc, subprocess.CalledProcessError) else '-'
        print(f'cleanup step={step} error={fault(exc)} exit={code}', file=sys.stderr, flush=True)
        raise
    print(f'cleanup step={step} ok', flush=True)


def rollback_transfer(home, test_home, home_id, test_id, runner, uid):
    # Only after a completed chown and before authentication. A multi-path
    # chown may have applied to a subset. Never follow links or change an
    # unpinned directory. The runner needs its original access to remove the
    # pinned bootstrap file and empty Library, not access to a used account.
    pending = []
    for path, expected in ((home, home_id), (test_home, test_id)):
        owner = path.lstat().st_uid
        require(owner in (runner, uid) and pin(path, owner, 0o700) == expected,
                'unverified partial transfer')
        if owner == uid:
            pending.append(str(path))
    if pending:
        run(SUDO + ['/usr/sbin/chown', '-h', str(runner), *pending])
    require(pin(home, runner, 0o700) == home_id and pin(test_home, runner, 0o700) == test_id,
            'unconfirmed ownership rollback')


def create_children(library, runner, pins, children):
    # Register each successful exclusive mkdir immediately for partial rollback.
    for name, label in LIBRARY_CHILDREN.items():
        children[name] = new_directory(library / name, runner, pins, LIBRARY_MODES[label])


def library_ids(library_id, children):
    require(tuple(children) == tuple(LIBRARY_CHILDREN), 'incomplete library initialization')
    return (library_id, *(identity for identity, _ in children.values()))


def check_children(library, children, owners):
    require(set(library.iterdir()) == {library / name for name in children}, 'unexpected library contents')
    for name, (expected, fd) in children.items():
        path = library / name
        info = os.fstat(fd)
        mode = LIBRARY_MODES[LIBRARY_CHILDREN[name]]
        require(info.st_uid in owners and f'{info.st_dev}:{info.st_ino}' == expected
                and pin(path, info.st_uid, mode) == expected, 'changed initial child')
        # The held descriptor predates transfer. Do not traverse a child as
        # the runner after ownership changed, or open any contained entry.
        require(not os.listdir(fd), 'nonempty initial child')


def remove_initial_library(library, library_id, runner, uid, children):
    owner = library.lstat().st_uid
    require(owner in (runner, uid) and pin(library, owner, 0o700) == library_id,
            'changed initial library')
    if owner == uid:
        run(SUDO + ['/usr/sbin/chown', '-h', str(runner), str(library)])
    require(pin(library, runner, 0o700) == library_id, 'unconfirmed Library rollback')
    check_children(library, children, (runner, uid))
    for name in reversed(children):
        expected, fd = children[name]
        path = library / name
        child_owner = os.fstat(fd).st_uid
        require(child_owner in (runner, uid) and pin(library, runner, 0o700) == library_id
                and pin(path, child_owner, LIBRARY_MODES[LIBRARY_CHILDREN[name]]) == expected,
                'directory changed during rollback')
        path.rmdir()
    library.rmdir()


def hosted():
    with ExitStack() as pins:
        hosted_run(pins)


def hosted_run(pins):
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
                           stderr=subprocess.DEVNULL, timeout=300,
                           env={**os.environ, 'CLICKY_NATIVE_CREDENTIAL_SMOKE': '0'})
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
    home = stage / ('clicky-login-home.' + name)
    library = home / 'Library'
    test_home = stage / ('clicky-native-home.' + name)
    script, binary = stage / 'session.py', stage / source.name
    created = False
    home_owner = runner
    profile_meta = None
    safe = True
    stage_mode = 0o700
    stage_id = pin(stage, runner, stage_mode)
    home_id = test_id = library_id = None
    children = {}
    transferring = False
    try:
        for src, dst, mode in ((Path(__file__), script, 0o444), (source, binary, 0o555)):
            shutil.copyfile(src, dst)
            dst.chmod(mode)
        stage.chmod(0o711)
        stage_mode = 0o711
        require(pin(stage, runner, stage_mode) == stage_id, 'staging directory replaced')
        home_id = new_private_home(home, runner, pins)
        test_id = new_private_home(test_home, runner, pins)
        require(home_id != test_id, 'login and test directories alias')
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
        nonce = secrets.token_hex(24)
        require(not any(home.iterdir()), 'unexpected new HOME contents')
        library_id, library_fd = new_directory(library, runner, pins)
        create_children(library, runner, pins, children)
        args = [str(uid), str(runner), *map(str, runner_audit), name, home_id, test_id,
                str(binary), *library_ids(library_id, children)]
        profile_meta = bootstrap_profile(home, nonce, args)
        require(pin(home, runner, 0o700) == home_id, 'private HOME changed during initialization')
        require(pin(test_home, runner, 0o700) == test_id and not any(test_home.iterdir()), 'test HOME changed')
        require(pin(library, runner, 0o700) == library_id, 'initial library replaced')
        check_children(library, children, (runner,))
        require(set(home.iterdir()) == {library, home / '.profile'}, 'unexpected initial HOME contents')
        require(not CANCEL and account_matches(record, guid), 'account changed before transfer')
        transferring = True
        safe = False
        try:
            paths = [library / name for name in children] + [library, test_home, home]
            run(SUDO + ['/usr/sbin/chown', '-h', f'{uid}:20', *map(str, paths)])
        except subprocess.CalledProcessError as exc:
            safe = exc.returncode > 0
            raise
        safe = True
        # Traversal of the login HOME now belongs to the new account. Verify
        # the held descriptor here and the directory entry in that session.
        descriptors = {'library': library_fd}
        descriptors.update((LIBRARY_CHILDREN[name], fd) for name, (_, fd) in children.items())
        for label, fd in descriptors.items():
            mode = LIBRARY_MODES[label]
            transferred = os.fstat(fd)
            if transferred.st_uid != uid:
                print(f'setup step={label}-owner', file=sys.stderr)
                raise RuntimeError('unconfirmed directory transfer')
            if stat.S_IMODE(transferred.st_mode) != mode:
                print(f'setup step={label}-mode', file=sys.stderr)
                raise RuntimeError('unconfirmed directory mode')
        require(not CANCEL and pin(home, uid, 0o700) == home_id
                and pin(test_home, uid, 0o700) == test_id, 'unexpected HOME ownership')
        home_owner = uid
        transferring = False
        safe = False
        gate = (nonce, uid, runner, runner_audit)
        status, lines = authenticate(name, uid, record, guid, home, home_id, gate)
        try:
            safe, success = session_result(status, lines, nonce, uid, runner, runner_audit)
        except Exception:
            print('login wrapper or session receipt rejected; removal withheld; VM disposal required', file=sys.stderr)
            raise
        print(f'writer receipt permits removal={safe} native_success={success}', flush=True)
        require(success, 'login failed or incomplete native receipt')
    finally:
        with cleanup_evidence('account and HOME cleanup'):
            if not safe:
                print('cleanup step=authorization withheld; VM disposal required', file=sys.stderr)
                raise RuntimeError('unconfirmed transfer or login lifecycle')
            with cleanup_step('stage-pin'):
                require(pin(stage, runner, stage_mode) == stage_id, 'staging identity changed')
            if transferring:
                with cleanup_step('transfer-rollback'):
                    require(account_matches(record, guid), 'changed account during transfer')
                    rollback_transfer(home, test_home, home_id, test_id, runner, uid)
            if home_id is not None:
                with cleanup_step('login-pin'):
                    require(pin(home, home_owner, 0o700) == home_id, 'changed login directory')
            if test_id is not None:
                with cleanup_step('test-pin'):
                    require(pin(test_home, home_owner, 0o700) == test_id, 'changed test HOME')
            if created:
                with cleanup_step('account-binding'):
                    require(account_matches(record, guid), 'refusing to delete foreign account')
                    if home_owner == uid:
                        require(pwd.getpwuid(uid).pw_name == name and pwd.getpwnam(name).pw_dir == str(home),
                                'account or HOME mapping changed')
            if library_id is not None and home_owner == runner:
                with cleanup_step('initial-library-rmdir'):
                    require(pin(home, runner, 0o700) == home_id, 'changed initial HOME')
                    remove_initial_library(library, library_id, runner, uid, children)
            if test_id is not None:
                with cleanup_step('test-rmdir'):
                    require(pin(test_home, home_owner, 0o700) == test_id, 'changed test HOME')
                    if home_owner == uid:
                        run(SUDO + ['/bin/rmdir', str(test_home)])
                    else:
                        test_home.rmdir()
            if home_id is not None:
                with cleanup_step('login-rmdir'):
                    require(pin(home, home_owner, 0o700) == home_id, 'changed login directory')
                    if home_owner == uid:
                        run(SUDO + ['/bin/rmdir', str(home)])
                    else:
                        if profile_meta is not None:
                            profile = home / '.profile'
                            require(os.path.samestat(profile.lstat(), profile_meta), 'changed bootstrap profile')
                            profile.unlink()
                        home.rmdir()
            if created:
                with cleanup_step('account-delete'):
                    require(account_matches(record, guid), 'account changed before removal')
                    run(SUDO + DSCL + ['-delete', record])
                with cleanup_step('account-absent'):
                    require(name not in run(DSCL + ['-list', '/Users']).splitlines(), 'account still present')
            with cleanup_step('stage-rmdir'):
                for path in (script, binary):
                    path.unlink(missing_ok=True)
                stage.rmdir()
            print('cleanup: temporary account, login and test directories and staged files absent')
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


def session_self_test(rejected):
    from contextlib import redirect_stdout
    from io import StringIO
    from unittest.mock import patch

    gate = ('sample-id', 123456, 501, (501, 300))
    tag = 'sample-id:123456:123456:301:'
    pre = PREFLIGHT + tag + ','.join(EXPECTED[:-1])
    final = PREFIX + tag + ','.join(EXPECTED)
    require(permission(pre, *gate) == b'proceed-sample-id\n', 'preflight reply')
    for bad in (pre.replace('301', '300'), pre.replace('37', '0'), pre.replace('sample-id', 'other')):
        rejected(permission, bad, *gate)
    with redirect_stdout(StringIO()):
        require(session_result(0, [pre, final], *gate) == (True, True), 'successful session lost')
        refused = PREFIX + 'sample-id:123456:501:300:zero=1:no-writer'
        rejected(session_result, 0, [refused], *gate)
        verified = PREFIX + tag + 'zero=1:no-writer'
        require(session_result(0, [verified], *gate) == (True, False), 'PAM zero hid refusal')
        require(session_result(0, [pre, final.replace('0:complete', '1:empty')], *gate) == (True, False),
                'inner failure hidden')
        for lines in ([], [final], [final, pre], [pre, pre, final], [pre, final, final],
                      [pre, final.replace('sample-id', 'old')], [pre, final.replace('301', '302')],
                      [pre, final.replace('37', '0')], [pre, final.replace('0:complete', '1:complete')]):
            rejected(session_result, 0, lines, *gate)
        rejected(session_result, 256, [pre, final], *gate)

    # Inject all terminal I/O. The test never opens a PTY or invokes login.
    with patch.object(termios, 'tcgetattr', return_value=[0, 0, 0, termios.ECHO]) as attributes, \
            patch.object(os, 'write', side_effect=lambda fd, data: len(data)) as write:
        fake = Terminal(None, None, (b'password:',), bytearray(b'synthetic-only'), gate)
        fake.data.extend(b'Password: ')
        rejected(fake.answer)
        blocked = Terminal(None, None, (b'password:',), bytearray(b'synthetic-only'), gate)
        blocked.data.extend((pre + '\n').encode())
        rejected(blocked.answer)
        write.assert_not_called()
        attributes.return_value[3] = 0
        fake.answer()
        fake.answer()
        require(write.call_count == 1, 'repeated authentication input')
        fake.data.extend(('\n' + pre + '\n').encode())
        fake.answer()
        require(fake.permitted and write.call_count == 2, 'missing preflight handshake')
        fake.data.extend(fake.secret)
        rejected(fake.answer)

    samples = [(0, [READY]), (37, [READY]), (1, [REFUSED, NO_WRITER]), (0, [EMPTY, END])]
    current = (123456, 301)
    for fault in (None, 0, 1, 2, 3):
        calls = []
        def launch(args, **kwargs):
            index = len(calls)
            calls.append(args[3])
            code, lines = samples[index]
            if index == fault:
                lines = lines + [END]
            return subprocess.CompletedProcess(args, code, ('\n'.join(lines) + '\n').encode(), final.encode())
        with patch.dict(globals(), audit=lambda: current):
            if fault is None:
                require(supervise([], current, launch, lambda _: None) == ','.join(EXPECTED), 'bad inner results')
            else:
                rejected(supervise, [], current, launch, lambda _: None)
        require(tuple(calls) == PHASES[:4 if fault is None else fault + 1], 'continued after failure')


def diagnostic_self_test(rejected):
    from contextlib import redirect_stdout
    from io import StringIO
    from unittest.mock import Mock, patch

    nonce = 'd' * 48
    sentinel = '/private/untrusted/DO-NOT-LOG'
    current = (123456, 301)
    cases = {
        'native': ('removed', 'absent', 'confirmed', 'ok'),
        'dual': ('failed', 'absent', 'confirmed', 'ok'),
        'eof': ('withheld', 'absent', 'missing', 'unknown'),
        'group': ('withheld', 'failed', 'confirmed', 'unknown'),
        'limit': ('withheld', 'absent', 'confirmed', 'limit'),
        'cancel-wait': ('withheld', 'failed', 'confirmed', 'unknown'),
        'cancel': ('withheld', 'failed', 'missing', 'unknown'),
    }
    for case, effects in cases.items():
        with tempfile.TemporaryDirectory() as root:
            home = Path(root)
            account = (current[0], 501, (501, 300), home, 'login', home, 'pin', 'synthetic', 'library', {20})
            # Exercise the real supervisor, including the anonymous pipe and
            # output cap. No process or signal may escape the synthetic setup.
            fake_os = Mock(wraps=os, environ={}, devnull=os.devnull, write=Mock(), umask=Mock())
            fake_os.getuid.return_value = fake_os.geteuid.return_value = current[0]
            def killpg(_pid, sig):
                if case not in ('group', 'cancel', 'cancel-wait'):
                    raise ProcessLookupError()
                if sig and not (case == 'cancel-wait' and sig == signal.SIGTERM):
                    raise PermissionError(sentinel)

            fake_os.killpg = killpg
            output = StringIO()

            def fake_pin(path, *_):
                if case == 'dual' and path == home:
                    raise OSError(sentinel)
                return 'pin'

            def poll():
                if case.startswith('cancel'):
                    cancel(signal.SIGTERM, None)
                    return None
                return 101

            def popen(_args, **options):
                options['stdout'].write(b'x' * 65537 if case == 'limit' else sentinel.encode())
                child = Mock(pid=12345, poll=poll, returncode=None if case.startswith('cancel') else 101)
                child.wait.return_value = -15
                return child

            readiness = [] if case in ('eof', 'cancel') else [True]
            with patch.dict(globals(), os=fake_os, check_account=lambda *_: account, pin=fake_pin,
                            login_state=lambda *_: {},
                            audit=lambda: current, CANCEL=0, WRITER_STARTED=False), \
                    patch.object(subprocess, 'Popen', popen), \
                    patch.object(select, 'select', return_value=(readiness, [], [])), \
                    patch.object(sys, 'argv', ['synthetic', '--inside', '123456', '301']), redirect_stdout(output):
                try:
                    inner_main()
                except SystemExit as exc:
                    require(exc.code == 1, 'wrong inner failure code')
                else:
                    raise AssertionError('native failure passed')
            payload = fake_os.write.call_args.args[1]
            primary = ('native-exit', '101', 'check')
            if case.startswith('cancel'):
                primary = ('writer', '-15' if case == 'cancel-wait' else '-', 'cancelled')
            require(len(payload) <= 96 and parse_detail(payload) == (*primary, *effects),
                    'first failure or cleanup evidence lost')
            require(output.getvalue().splitlines() == ([EMPTY] if case == 'native' else []),
                    'incorrect cleanup receipt')
            if effects[0] == 'withheld':
                require((home / 'Library' / 'Keychains').is_dir(), 'unsafe writer cleanup')

            def launch(args, **options):
                index = PHASES.index(args[3])
                code, text = [(0, READY), (37, READY), (1, REFUSED + '\n' + NO_WRITER),
                              (1, output.getvalue())][index]
                if index == 3:
                    os.write(options['stderr'], payload)
                return subprocess.CompletedProcess(args, code, text.encode())

            observation = Observation()
            with patch.dict(globals(), audit=lambda: current):
                if case != 'native':
                    rejected(supervise, [], current, launch, lambda _: None, observation)
                    require(observation.stage == 'receipt', 'missing receipt not diagnosed')
                else:
                    trace = supervise([], current, launch, lambda _: None, observation)
                    require(trace.endswith('inside=1:empty'), 'native failure mistaken for success')
            log = StringIO()
            frame = observation.frame(nonce)
            with redirect_stdout(log):
                display_diagnostic(frame.encode(), nonce)
            expected = (f'inner_exit=1 stage={primary[0]} native_exit={primary[1]} first={primary[2]} '
                        f'cleanup={effects[0]} group={effects[1]} eof={effects[2]} output={effects[3]}')
            require(len(frame.encode()) <= 192 and expected in log.getvalue() and sentinel not in log.getvalue(),
                    'sanitized diagnostic lost')
            require(receipts(0, [frame]) == (False, False), 'diagnostic authorized cleanup')
            rejected(session_result, 0, [frame], nonce, current[0], 501, (501, 300))

    def fail_supervisor(_nonce, _profile, _args, state):
        state.stage = 'profile'
        raise OSError(sentinel)

    channel = StringIO()
    with patch.dict(globals(), run_session=fail_supervisor), redirect_stdout(channel), \
            patch.object(sys, 'argv', ['synthetic', '--session', nonce, 'profile']):
        try:
            session_main()
        except SystemExit as exc:
            require(exc.code == 1, 'supervisor error exit lost')
        else:
            raise AssertionError('supervisor failure passed')
    log = StringIO()
    with redirect_stdout(log):
        display_diagnostic(channel.getvalue().encode(), nonce)
    require('supervisor=profile error=os-error' in log.getvalue() and sentinel not in channel.getvalue(),
            'supervisor exception was lost or leaked')
    rejected(session_result, 0, channel.getvalue().splitlines(), nonce, current[0], 501, (501, 300))

    for raw in (sentinel.encode(), payload + b'\n' + payload, b'x' * 4096, b'\xff'):
        require(parse_detail(raw) == MISSING, 'untrusted inner output accepted')
    log = StringIO()
    with redirect_stdout(log):
        for invalid in (frame.replace(nonce, 'stale'), frame + '\n' + frame,
                        frame.replace('cancelled', sentinel), frame.replace('missing', sentinel),
                        frame.replace('receipt', sentinel), frame + 'x' * 256):
            display_diagnostic(invalid.encode(), nonce)
    require(not log.getvalue(), 'invalid diagnostic leaked')


def synthetic_library(library, owner, pins):
    library_id, _ = new_directory(library, owner, pins)
    children = {}
    create_children(library, owner, pins, children)
    return library_ids(library_id, children)


def home_self_test(rejected):
    from unittest.mock import Mock, patch

    with tempfile.TemporaryDirectory() as root, ExitStack() as pins:
        owner = os.getuid()
        login = Path(root).resolve() / 'login'
        home = login.with_name('test')
        login_id = new_private_home(login, owner, pins)
        home_id = new_private_home(home, owner, pins)
        diagnostic = InnerDiagnostic()
        metadata = login / '.CFUserTextEncoding'
        metadata.write_bytes(b'0:0')
        metadata.chmod(0o600)
        keys = login / 'Library' / 'Keychains'
        directory_ids = synthetic_library(keys.parent, owner, pins)
        state = login_state(login, owner, login_id, diagnostic, directory_ids)
        require(metadata in state and keys in state and not any(home.iterdir()), 'login state not isolated')
        foreign = keys / 'foreign'
        foreign.write_bytes(b'keep')
        rejected(login_state, login, owner, login_id, diagnostic, directory_ids)
        require(diagnostic.stage == 'keys-nonempty' and foreign.read_bytes() == b'keep', 'foreign store ignored')
        foreign.unlink()
        metadata.write_bytes(b'unrecognized')
        rejected(login_state, login, owner, login_id, diagnostic, directory_ids)
        require(diagnostic.stage == 'login-metadata' and metadata.exists(), 'unknown metadata removed')
        metadata.unlink()
        metadata.symlink_to(home)
        rejected(login_state, login, owner, login_id, diagnostic, directory_ids)
        metadata.unlink()
        foreign = home / 'foreign'
        foreign.write_bytes(b'keep')
        account = (123456, 501, (501, 300), login, login_id, home, home_id, 'synthetic', directory_ids, {20})
        fake = Mock()
        fake.getuid.return_value = fake.geteuid.return_value = 123456
        with patch.dict(globals(), os=fake, check_account=lambda *_: account,
                        audit=lambda: (123456, 301), login_state=lambda *_: state), \
                patch.object(sys, 'argv', ['synthetic', '--zero', '123456', '301']):
            rejected(inside, diagnostic)
            require(diagnostic.stage == 'test-empty', 'nonempty test HOME accepted')
            fake.geteuid.return_value = 501
            rejected(inside, diagnostic)
            require(diagnostic.stage == 'identity', 'effective UID drift accepted')
            rejected(checked_audit, diagnostic, (123456, 302))
            require(diagnostic.stage == 'audit-match', 'session drift accepted')
            with patch.dict(globals(), audit=Mock(side_effect=RuntimeError('unavailable'))):
                rejected(checked_audit, diagnostic)
                require(diagnostic.stage == 'audit-read', 'audit read failure lost')
        require(foreign.read_bytes() == b'keep', 'foreign test file changed')
        login.rename(login.with_name('previous'))
        login.mkdir(mode=0o700)
        rejected(login_state, login, owner, login_id, diagnostic, directory_ids)
        require(diagnostic.stage == 'login-pin', 'replaced login directory accepted')


def login_cleanup_self_test(rejected):
    from contextlib import redirect_stdout
    from io import StringIO
    from unittest.mock import Mock, patch

    # Exercise both sides of the control channel. Only child execution, account
    # lookups, audit identity and terminal input are synthetic.
    owner = os.getuid()
    uid = 123456 if owner != 123456 else 123457
    gate = ('cleanup-test', uid, owner, (owner, 300))
    current = (uid, 301)
    real_pin, real_state = pin, login_state
    good = [(0, READY), (37, READY), (1, REFUSED + '\n' + NO_WRITER), (0, EMPTY + '\n' + END)]
    paths = [good, good[:-1] + [(1, EMPTY)]] + [good[:i] + [(1, NO_WRITER)] for i in range(4)]
    changes = ('none', 'uid', 'audit', 'foreign', 'test', 'metadata', 'bad', 'wrong-code', 'cleanup-error')
    for replies, change in itertools.product(paths, changes):
        with tempfile.TemporaryDirectory() as root, ExitStack() as pins:
            login = Path(root).resolve() / 'login'
            home = login.with_name('test')
            login_id = new_private_home(login, owner, pins)
            home_id = new_private_home(home, owner, pins)
            profile = login / '.profile'
            profile.touch()
            profile.chmod(0o444)
            meta = profile.lstat()
            encoding = login / '.CFUserTextEncoding'
            encoding.write_bytes(b'0:0')
            encoding.chmod(0o600)
            directory = login / 'Library' / 'Preferences'
            directory_ids = synthetic_library(directory.parent, owner, pins)
            account = (uid, owner, gate[3], login, login_id, home, home_id, 'synthetic', directory_ids, {20})
            foreign = (home if change == 'test' else login) / 'unknown'
            tty = Mock()
            tty.buffer.readline.return_value = b'proceed-cleanup-test\n'
            observed = Observation()
            channel = StringIO()
            audit_mock = Mock(return_value=current)
            effective = Mock(return_value=uid)

            def launch(args, **options):
                index = PHASES.index(args[3])
                code, text = replies[index]
                if index == len(replies) - 1:
                    if change == 'uid':
                        effective.return_value = owner
                    elif change == 'audit':
                        audit_mock.return_value = (uid, 302)
                    elif change in ('foreign', 'test'):
                        foreign.write_bytes(b'keep')
                    elif change == 'metadata':
                        encoding.rename(login.parent / 'prior')
                        encoding.write_bytes(b'0:0')
                    elif change == 'bad':
                        text += '\n' + END
                    elif change == 'wrong-code':
                        code = 2
                    if code:
                        os.write(options['stderr'], b'setup|-|check|not-started|unknown|unknown|unknown')
                return subprocess.CompletedProcess(args, code, text.encode())

            unlink = Path.unlink

            def remove(path, *args, **kwargs):
                if change == 'cleanup-error' and path == encoding:
                    raise PermissionError('synthetic cleanup failure')
                return unlink(path, *args, **kwargs)

            with patch.dict(globals(), audit=audit_mock, check_account=lambda *_: account,
                            pin=lambda path, _, mode: real_pin(path, owner, mode),
                            login_state=lambda path, _, ident, diag, lib: real_state(path, owner, ident, diag, lib)), \
                    patch.object(os, 'getuid', return_value=uid), patch.object(os, 'geteuid', effective), \
                    patch.object(Path, 'unlink', remove), patch.object(subprocess, 'run', launch), \
                    patch.object(sys, 'stdin', tty), \
                    patch.object(select, 'select', return_value=([tty], [], [])), redirect_stdout(channel):
                args = (gate[0], f'{meta.st_dev}:{meta.st_ino}', [], observed)
                if change == 'none':
                    run_session(*args)
                    result = session_result(0, channel.getvalue().splitlines(), *gate)
                    require(result == (True, replies == good), 'cleanup changed the test result')
                    require(not any(login.iterdir()) and not any(home.iterdir()), 'login metadata remained')
                else:
                    if change == 'cleanup-error':
                        try:
                            run_session(*args)
                        except PermissionError as exc:
                            observed.error = fault(exc)
                        require(observed.stage == 'login-clean' and observed.error == 'os-error'
                                and encoding.exists(), 'secondary cleanup failure lost')
                    else:
                        rejected(run_session, *args)
                        require(encoding.exists() and directory.is_dir(), 'invalid session removed metadata')
                    rejected(session_result, 0, channel.getvalue().splitlines(), *gate)
                    if change in ('foreign', 'test'):
                        require(foreign.read_bytes() == b'keep', 'foreign entry removed')
                if replies[-1][0]:
                    require(observed.detail[2] == 'check', 'primary diagnostic lost')


def library_self_test(rejected):
    from contextlib import redirect_stdout
    from io import StringIO
    from unittest.mock import patch

    owner = os.getuid()
    nonce = 'd' * 48
    with tempfile.TemporaryDirectory() as root, ExitStack() as pins:
        home = Path(root).resolve()
        home_id = pin(home, owner, 0o700)
        library = home / 'Library'
        with patch.object(os, 'open', side_effect=RuntimeError('synthetic open failure')):
            rejected(new_directory, library, owner, pins)
        require(not library.exists(), 'partial directory left behind')
        with patch.object(os, 'fchmod', side_effect=RuntimeError('synthetic profile failure')):
            rejected(bootstrap_profile, home, nonce, ['123456'])
        require(not (home / '.profile').exists(), 'partial bootstrap profile left behind')
        library_id, _ = new_directory(library, owner, pins)
        prefs = library / 'Preferences'
        with patch.object(os, 'open', side_effect=RuntimeError('synthetic open failure')):
            rejected(new_directory, prefs, owner, pins, 0o500)
        require(not prefs.exists(), 'partial Preferences left behind')
        children = {}
        create_children(library, owner, pins, children)
        directory_ids = library_ids(library_id, children)
        check_children(library, children, (owner,))
        state = Observation()

        def expect(stage):
            rejected(login_state, home, owner, home_id, state, directory_ids)
            require(state.stage == stage, 'wrong library diagnosis')
            inner = InnerDiagnostic()
            inner.stage = stage
            state.detail = parse_detail(inner.encode())
            log = StringIO()
            with redirect_stdout(log):
                display_diagnostic(state.frame(nonce).encode(), nonce)
            require('stage=' + stage + ' ' in log.getvalue() and 'supervisor=' + stage + ' ' in log.getvalue()
                    and 'untrusted' not in log.getvalue() and str(home) not in log.getvalue(),
                    'diagnostic missing or not sanitized')

        entries = [(library, 'library')]
        entries.extend((library / name, label) for name, label in LIBRARY_CHILDREN.items())
        for path, label in entries:
            path.chmod(0o755)
            expect(label + '-mode')
            path.chmod(0o700)
            if path == prefs:
                expect('prefs-mode')
                path.chmod(0o500)
            rejected(library_pin, path, owner + 1, label, state)
            require(state.stage == label + '-owner', 'wrong owner accepted')
            foreign = path / 'untrusted'
            if path == prefs:
                path.chmod(0o700)
            foreign.write_bytes(b'keep')
            if path == prefs:
                path.chmod(0o500)
            expect('library-unknown' if path == library else label + '-nonempty')
            rejected(remove_initial_library, library, library_id, owner, owner + 1, children)
            require(all((library / name).exists() for name in children), 'partial removal on foreign entry')
            if path == prefs:
                path.chmod(0o700)
            require(foreign.read_bytes() == b'keep', 'unknown entry modified')
            foreign.unlink()
            if path == prefs:
                path.chmod(0o500)
            # Keep the saved entry outside the directory being enumerated.
            with tempfile.TemporaryDirectory(dir=home.parent) as holding:
                saved = Path(holding) / 'saved'
                if path == prefs:
                    # Only the synthetic fault injector moves directories across parents.
                    path.chmod(0o700)
                path.rename(saved)
                path.symlink_to(saved)
                expect(label + '-type')
                path.unlink()
                saved.rename(path)
                if path == prefs:
                    path.chmod(0o500)
            if path != library:
                path.rmdir()
                expect(label + '-pin')
                path.mkdir(mode=LIBRARY_MODES[label])
                expect(label + '-pin')
                rejected(remove_initial_library, library, library_id, owner, owner + 1, children)
                require(set(library.iterdir()) == {library / name for name in children}, 'partial removal')
                path.rmdir()
                children[path.name] = new_directory(path, owner, pins, LIBRARY_MODES[label])
                directory_ids = library_ids(library_id, children)
        remove_initial_library(library, library_id, owner, owner + 1, children)
        library.mkdir(mode=0o700)
        expect('library-pin')
        rejected(remove_initial_library, library, library_id, owner, owner + 1, children)
        require(library.exists(), 'changed Library removed')


def transfer_self_test():
    from unittest.mock import patch

    # Model all partial chown outcomes. Refuse even a metadata lookup through
    # another user's 0700 ancestor, as on a real cross-user rollback.
    runner, uid = os.getuid(), os.getuid() + 1
    lstat = Path.lstat
    fstat = os.fstat
    for stop in LIBRARY_CHILDREN:
        with tempfile.TemporaryDirectory() as root, ExitStack() as pins:
            library = Path(root).resolve() / 'Library'
            library_id, _ = new_directory(library, runner, pins)
            children = {}
            original = new_directory

            def fail_at(path, *args):
                if path.name == stop:
                    raise OSError('synthetic mkdir failure')
                return original(path, *args)

            with patch.dict(globals(), new_directory=fail_at):
                try:
                    create_children(library, runner, pins, children)
                except OSError:
                    require(tuple(children) == tuple(LIBRARY_CHILDREN)[:list(LIBRARY_CHILDREN).index(stop)],
                            'lost partial initialization')
                else:
                    raise AssertionError('missing mkdir failure')
            remove_initial_library(library, library_id, runner, uid, children)
            require(not library.exists(), 'partial initialization not removed')

    for transferred in itertools.product((False, True), repeat=3 + len(LIBRARY_CHILDREN)):
        with tempfile.TemporaryDirectory() as root, ExitStack() as pins:
            home = Path(root).resolve() / 'login'
            test = home.with_name('test')
            library = home / 'Library'
            ids = [new_private_home(path, runner, pins) for path in (home, test, library)]
            children = {}
            create_children(library, runner, pins, children)
            paths = [home, test, library] + [library / name for name in children]
            owners = {path: uid if moved else runner for path, moved in zip(paths, transferred)}
            descriptors = {fd: library / name for name, (_, fd) in children.items()}

            def mapped(info, path):
                fields = list(info)
                fields[4] = owners.get(path, runner)
                return os.stat_result(fields)

            def simulated_lstat(path):
                require(all(owners.get(parent, runner) == runner for parent in path.parents),
                        'inaccessible ancestor')
                return mapped(lstat(path), path)

            def simulated_fstat(fd):
                return mapped(fstat(fd), descriptors[fd])

            def simulated_run(command):
                prefix = SUDO + ['/usr/sbin/chown', '-h', str(runner)]
                require(command[:len(prefix)] == prefix, 'unexpected rollback command')
                for value in command[len(prefix):]:
                    path = Path(value)
                    require(path in (home, test, library) and owners[path] == uid, 'unexpected transfer target')
                    owners[path] = runner

            with patch.object(Path, 'lstat', simulated_lstat), patch.object(os, 'fstat', simulated_fstat), \
                    patch.dict(globals(), run=simulated_run):
                rollback_transfer(home, test, ids[0], ids[1], runner, uid)
                remove_initial_library(library, ids[2], runner, uid, children)
            require(not any(home.iterdir()) and not any(test.iterdir()), 'partial transfer not cleaned')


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
    session_self_test(rejected)
    home_self_test(rejected)
    library_self_test(rejected)
    transfer_self_test()
    login_cleanup_self_test(rejected)
    diagnostic_self_test(rejected)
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
    print('self-test: identity, directory, executable, process group, EOF, terminal recovery, '
          '363 receipt cases, authentication, session handshake, separate homes, '
          '54 login cleanup cases, 64 transfer outcomes, pinned login directories and diagnostic isolation passed')


if __name__ == '__main__':
    os.umask(0o077)
    for sig in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, cancel)
    if sys.argv[1:] == ['--self-test']:
        self_test()
    elif sys.argv[1:] == ['--hosted']:
        try:
            hosted()
        except Exception as exc:
            raise SystemExit('hosted smoke failed: ' + fault(exc)) from None
    elif sys.argv[1:2] == ['--session']:
        session_main()
    elif sys.argv[1:2] and sys.argv[1] in PHASES:
        inner_main()
    else:
        raise SystemExit('explicit mode required')
