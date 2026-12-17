#!/bin/sh
set -eu
umask 077

command -v python3 >/dev/null 2>&1 || { echo 'Python 3 is required.' >&2; exit 1; }
exec python3 - "$@" 3<&0 <<'PY'
import argparse
import base64
import contextlib
import fcntl
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import plistlib
import pwd
import re
import shutil
import signal
import socket
import stat
import subprocess
import tempfile
import time
from urllib.parse import urlsplit
from uuid import uuid4

PUBLIC_KEY = 'kSIv+agT4RsABust/LmvPVjfWDxZxM0YKL03gts/UEM='
RELEASES = 'https://github.com/labsiqbal/minarbot/releases'
LIMIT = 1 << 30
VERSION = r'[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9.-]+)?'
ID = VERSION + r'-[a-f0-9]{8,40}'


def require(condition, message):
    if not condition:
        raise ValueError(message)


def curl(url, *, output=None, limit=131072, body=None, origin=None, token=None, redirects=False):
    scheme = '=http,https' if urlsplit(url).scheme == 'http' else '=https'
    command = ['curl', '-qfsS', '--connect-timeout', '5', '--max-time', '300' if output else '15',
               '--proto', scheme, '--max-filesize', str(limit)]
    if urlsplit(url).hostname in ('127.0.0.1', '::1'):
        command += ['--noproxy', '*']
    if redirects:
        command += ['--location', '--max-redirs', '4', '--proto-redir', scheme]
    if output is not None:
        command += ['--output', str(output)]
    input_bytes = None
    if body is not None:
        command += ['-H', 'Content-Type: application/json', '--data-binary', '@-' if token is None else json.dumps(body)]
        if token is None:
            input_bytes = json.dumps(body).encode()
    if origin is not None:
        command += ['-H', 'Origin: ' + origin]
    if token is not None:
        command += ['-H', '@-']
        input_bytes = ('Authorization: Bearer ' + token + '\n').encode()
    result = subprocess.run(command + ['--', url], input=input_bytes, stdout=subprocess.PIPE,
                            stderr=subprocess.DEVNULL, check=False)
    require(result.returncode == 0, 'Request failed: ' + url)
    return result.stdout


def valid_origin(value):
    url = urlsplit(value)
    return (url.netloc and not url.username and not url.password and url.hostname
            and value == f'{url.scheme}://{url.netloc}'
            and (url.scheme == 'https' or
                 url.scheme == 'http' and url.hostname in ('127.0.0.1', '::1'))
            and not any(c.isspace() or ord(c) < 32 for c in value))


# Ed25519 verification as RFC 8032 section 5.1.7 gives it, so installing needs
# no OpenSSL 3 (macOS ships LibreSSL, which cannot verify Ed25519).
ED_P = 2 ** 255 - 19
ED_L = 2 ** 252 + 27742317777372353535851937790883648493
ED_D = -121665 * pow(121666, ED_P - 2, ED_P) % ED_P
ED_ROOT = pow(2, (ED_P - 1) // 4, ED_P)


def ed_add(a, b):
    x1, y1, z1, t1 = a
    x2, y2, z2, t2 = b
    e = (y1 - x1) * (y2 - x2) % ED_P
    f = (y1 + x1) * (y2 + x2) % ED_P
    g = 2 * t1 * t2 * ED_D % ED_P
    h = 2 * z1 * z2 % ED_P
    e, f, g, h = f - e, h - g, h + g, f + e
    return (e * f % ED_P, g * h % ED_P, f * g % ED_P, e * h % ED_P)


def ed_multiply(scalar, point):
    result = (0, 1, 1, 0)
    while scalar:
        if scalar & 1:
            result = ed_add(result, point)
        point = ed_add(point, point)
        scalar >>= 1
    return result


def ed_decode(data):
    y = int.from_bytes(data, 'little')
    sign, y = y >> 255, y & ((1 << 255) - 1)
    if y >= ED_P:
        return None
    square = (y * y - 1) * pow(ED_D * y * y + 1, ED_P - 2, ED_P) % ED_P
    x = pow(square, (ED_P + 3) // 8, ED_P)
    if (x * x - square) % ED_P:
        x = x * ED_ROOT % ED_P
    if (x * x - square) % ED_P or (x == 0 and sign):
        return None
    if x & 1 != sign:
        x = ED_P - x
    return (x, y, 1, x * y % ED_P)


ED_BASE = ed_decode((4 * pow(5, ED_P - 2, ED_P) % ED_P).to_bytes(32, 'little'))


def ed25519_verify(public_key, message, signature):
    if len(public_key) != 32 or len(signature) != 64:
        return False
    key, point = ed_decode(public_key), ed_decode(signature[:32])
    scalar = int.from_bytes(signature[32:], 'little')
    if key is None or point is None or scalar >= ED_L:
        return False
    digest = hashlib.sha512(signature[:32] + public_key + message).digest()
    left = ed_multiply(scalar, ED_BASE)
    right = ed_add(point, ed_multiply(int.from_bytes(digest, 'little') % ED_L, key))
    return ((left[0] * right[2] - right[0] * left[2]) % ED_P == 0
            and (left[1] * right[2] - right[1] * left[2]) % ED_P == 0)


def fetch_signed_manifest(base, tag, channel='stable'):
    manifest_file = 'nightly.json' if (channel == 'nightly' and not tag) else 'latest.json'
    prefix = f'download/{tag}' if tag else ('download/nightly' if channel == 'nightly' else 'latest/download')
    signed = curl(f'{base}/{prefix}/{manifest_file}', redirects=True)
    signature = base64.b64decode(
        curl(f'{base}/{prefix}/{manifest_file}.sig', limit=88, redirects=True), validate=True)
    require(ed25519_verify(base64.b64decode(PUBLIC_KEY), signed, signature),
            'Invalid GitHub release signature.')
    manifest = json.loads(signed)
    version, release_id, commit = (manifest.get(k, '') for k in ('version', 'id', 'commit'))
    require(re.fullmatch(VERSION, version) and re.fullmatch(ID, release_id)
            and re.fullmatch(r'[a-f0-9]{40}', commit) and release_id.startswith(version + '-')
            and commit.startswith(release_id[len(version) + 1:])
            and (tag is None or tag == f'v{version}' or (channel == 'nightly' and tag == 'nightly')),
            'Invalid GitHub release metadata.')
    return manifest


def signed_archive(stage, base, system, arch, tag, embedded, channel='stable'):
    manifest = fetch_signed_manifest(base, tag, channel)
    version = manifest['version']
    name = f'minarbot-{version}-{system}-{arch}.tar.gz'
    asset = manifest.get('assets', {}).get(name)
    if asset is None and system == 'linux' and arch == 'x86_64' and manifest.get('archive') == name:
        asset = manifest
    # Only Stable builds the Intel Mac.
    require(asset is not None or channel != 'nightly' or (system, arch) != ('macos', 'x86_64'),
            'Nightly has no Intel Mac build. Install Stable by running the installer without --channel nightly.')
    require(asset is not None, f'Release does not contain {name}.')
    digest, size = asset.get('sha256', ''), asset.get('size', 0)
    require(re.fullmatch(r'[a-f0-9]{64}', digest) and type(size) is int and 0 < size <= LIMIT,
            'Invalid GitHub release archive metadata.')
    archive = stage / name
    if embedded:
        fd = os.open(embedded, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, 'rb') as source, archive.open('xb') as output:
            info = os.fstat(source.fileno())
            require(stat.S_ISREG(info.st_mode) and info.st_size == size, 'Release archive size mismatch.')
            remaining = size
            while remaining:
                chunk = source.read(min(65536, remaining))
                require(chunk, 'Release archive size mismatch.')
                output.write(chunk)
                remaining -= len(chunk)
    else:
        dl_tag = tag if tag else ('nightly' if channel == 'nightly' else f'v{version}')
        curl(f'{base}/download/{dl_tag}/{name}', output=archive, limit=size, redirects=True)
    require(archive.stat().st_size == size, 'Release archive size mismatch.')
    with archive.open('rb') as stream:
        checksum = hashlib.sha256()
        for chunk in iter(lambda: stream.read(65536), b''):
            checksum.update(chunk)
    require(checksum.hexdigest() == digest, 'Release archive SHA-256 mismatch.')
    return archive, manifest


def extract(archive, destination, manifest):
    import tarfile
    destination.mkdir(mode=0o700)
    total = 0
    with tarfile.open(archive, 'r|gz') as package:
        for member in package:
            relative = PurePosixPath(member.name)
            require(not relative.is_absolute() and '..' not in relative.parts
                    and (member.isdir() or member.isfile()), 'Unsafe archive entry.')
            target = destination.joinpath(*relative.parts)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
            else:
                total += member.size
                require(total <= 2 * LIMIT and target != destination, 'Release exceeds extraction bounds.')
                target.parent.mkdir(parents=True, exist_ok=True)
                with package.extractfile(member) as source, target.open('xb') as output:
                    shutil.copyfileobj(source, output)
                if member.mode & 0o111:
                    target.chmod(0o700)
    info = json.loads((destination / 'release.json').read_bytes())
    if manifest is not None:
        require(all(info.get(k) == manifest[k] for k in ('id', 'version', 'commit')),
                'Archive release metadata does not match the signed manifest.')
    require(all(os.access(destination / 'bin' / binary, os.X_OK) for binary in
                ('minarbot-server', 'minarbot-launcher')), 'Release lacks Rust binaries.')
    return info


def extract_bundled(stage, args):
    # The signed Tauri installer pins this archive digest in its native executable.
    archive = stage / 'runtime.tar.gz'
    checksum = hashlib.sha256()
    fd = os.open(args.archive, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, 'rb') as source, archive.open('xb') as target:
        status = os.fstat(source.fileno())
        require(stat.S_ISREG(status.st_mode) and 0 < status.st_size <= LIMIT,
                'Invalid desktop runtime archive size.')
        remaining = status.st_size
        while remaining:
            chunk = source.read(min(65536, remaining))
            require(chunk, 'Desktop runtime archive changed.')
            remaining -= len(chunk)
            checksum.update(chunk)
            target.write(chunk)
    require(checksum.hexdigest() == args.archive_sha256, 'Release archive SHA-256 mismatch.')
    info = extract(archive, stage / 'release', None)
    release_id, version, commit = (info.get(key, '') for key in ('id', 'version', 'commit'))
    require(re.fullmatch(ID, release_id) and re.fullmatch(VERSION, version)
            and re.fullmatch(r'[a-f0-9]{40}', commit) and release_id.startswith(version + '-')
            and commit.startswith(release_id[len(version) + 1:]) and args.tag == 'v' + version,
            'Invalid bundled release metadata.')
    return release_id


def write_private(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        temp = Path(stream.name)
        try:
            stream.write(value)
            stream.flush()
            os.fsync(stream.fileno())
            temp.replace(path)
        finally:
            temp.unlink(missing_ok=True)


def private_file(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid()
            and info.st_nlink == 1 and info.st_mode & 0o077 == 0,
            'Launcher configuration must be a private file owned by this user.')


def local_install(root, config, args, system, arch, base):
    channel = getattr(args, 'channel', 'stable') or 'stable'
    default_port = 4318 if channel == 'nightly' else 4317
    releases, data = root / 'releases', root / 'data'
    for directory in (releases, data, config.parent):
        directory.mkdir(parents=True, exist_ok=True)
    fd = os.open(releases / '.install.lock', os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    update = None
    with os.fdopen(fd) as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        current = releases / 'current'
        existing_id = None
        if current.is_symlink():
            installed = current.resolve(strict=True)
            existing_id = installed.name
            require(re.fullmatch(ID, existing_id) and installed.parent == releases.resolve()
                    and installed.is_dir(),
                    'Invalid existing Minarbot release selection.')
        else:
            require(not current.exists(), 'Existing current path must be a symlink.')
        with tempfile.TemporaryDirectory(prefix='.install-', dir=releases) as temporary:
            stage = Path(temporary)
            # The launcher owns the release selection of an existing install:
            # a newer release is only staged here and the running launcher
            # applies it, with its snapshot, trial and rollback.
            if existing_id is None or offered_newer(base, args, channel, existing_id):
                stage_dl = stage / 'dl'
                stage_dl.mkdir(mode=0o700)
                if args.archive_sha256:
                    release_id = extract_bundled(stage_dl, args)
                else:
                    archive, manifest = signed_archive(stage_dl, base, system, arch, args.tag, args.archive, channel)
                    release_id = manifest['id']
                    extract(archive, stage_dl / 'release', manifest)
                destination = releases / release_id
                require(not destination.is_symlink(), 'Invalid existing Minarbot release directory.')
                if not destination.exists():
                    (stage_dl / 'release').rename(destination)
                else:
                    require((destination / 'release.json').read_bytes() ==
                            (stage_dl / 'release/release.json').read_bytes(),
                            'Existing release metadata differs from the signed release.')
                if existing_id is None:
                    (stage / 'current').symlink_to(release_id)
                    (stage / 'current').replace(current)
                elif release_id != existing_id:
                    update = release_id
            release_id = existing_id or release_id
        env = config.parent / 'launcher.env'
        if not env.exists():
            require(not env.is_symlink(), 'Invalid launcher.env symlink.')
            values = '# Optional literal environment values for Minarbot.\n'
            if args.public_origin:
                values += 'MINARBOT_ALLOWED_ORIGINS=' + args.public_origin + '\n'
            write_private(env, values.encode())
        private_file(env)
        if config.exists():
            private_file(config)
            settings = json.loads(config.read_bytes())
            require(isinstance(settings, dict), 'Invalid launcher.json.')
            port = settings.get('port')
            port = default_port if port is None else port
            require(type(port) in (int, float) and 1 <= port <= 65535 and port == int(port)
                    and args.port in (None, port),
                    'Existing launcher.json uses a different port.')
            port = int(port)
            data = Path(settings.get('dataDir') or data)
        else:
            require(not config.is_symlink(), 'Invalid launcher.json symlink.')
            port = args.port or default_port
            settings = dict(channel=channel, dataDir=str(data), releasesDir=str(releases), envFile=str(env), port=port)
            write_private(config, (json.dumps(settings) + '\n').encode())
        command = [str(current / 'bin/minarbot-launcher'), '--config', str(config)]
        return release_id, port, command, update, data


def semver(value):
    core, _, pre = value.partition('-')
    return tuple(int(part) for part in core.split('.')), pre or None


def newer(candidate, current):
    """Whether release version `candidate` follows `current`, ordered as the launcher orders them."""
    (core, pre), (current_core, current_pre) = semver(candidate), semver(current)
    if core != current_core:
        return core > current_core
    if pre is None or current_pre is None:
        return pre is None and current_pre is not None
    if not (pre.startswith('nightly.') and current_pre.startswith('nightly.')):
        return False
    parts, current_parts = pre[8:].split('.'), current_pre[8:].split('.')
    for part, current_part in zip(parts, current_parts):
        if part.isdigit() and current_part.isdigit():
            part, current_part = int(part), int(current_part)
        if part != current_part:
            return part > current_part
    return len(parts) > len(current_parts)


def offered_newer(base, args, channel, existing_id):
    """Whether the release this run offers follows the installed one. A failed check keeps the install."""
    installed = existing_id.rsplit('-', 1)[0]
    if args.archive_sha256:
        return newer(args.tag[1:], installed)
    if args.ssh_install:
        return False
    try:
        return newer(fetch_signed_manifest(base, args.tag, channel)['version'], installed)
    except (ValueError, OSError, KeyError, TypeError):
        return False


def unit_bytes(channel):
    suffix = '-nightly' if channel == 'nightly' else ''
    title = 'Minarbot Nightly Rust server launcher' if channel == 'nightly' else 'Minarbot Rust server launcher'
    return f'''[Unit]
Description={title}
After=network.target

[Service]
Type=simple
ExecStart="%h/.local/share/minarbot{suffix}/releases/current/bin/minarbot-launcher" --config "%h/.config/minarbot{suffix}/launcher.json"
Restart=on-failure
RestartSec=2

[Install]
WantedBy=default.target
'''.encode()


def unit_name(channel):
    return 'minarbot-nightly.service' if channel == 'nightly' else 'minarbot.service'


def linger():
    """Keeps the user's service manager, and so Minarbot, running after the last session closes
    and starts it at boot. Says what to run when it cannot."""
    user = pwd.getpwuid(os.getuid()).pw_name
    loginctl = shutil.which('loginctl')
    if loginctl:
        state = subprocess.run([loginctl, 'show-user', user, '--property=Linger', '--value'],
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, check=False)
        if state.returncode == 0 and state.stdout.strip() == 'yes':
            return
        if subprocess.run([loginctl, '--no-ask-password', 'enable-linger', user], stdin=subprocess.DEVNULL,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False).returncode == 0:
            return
    print(f'Minarbot stops when you log out. To keep it running, run: sudo loginctl enable-linger {user}',
          flush=True)


def service(home, root, system, command, channel='stable'):
    if system == 'linux':
        unit = unit_name(channel)
        write_private(home / '.config/systemd/user' / unit, unit_bytes(channel))
        subprocess.run(['systemctl', '--user', 'daemon-reload'], check=True)
        subprocess.run(['systemctl', '--user', 'enable', '--now', unit], check=True)
        linger()
    else:
        label = 'com.minarbot.server.nightly' if channel == 'nightly' else 'com.minarbot.server'
        agent = home / 'Library/LaunchAgents' / (label + '.plist')
        logfile = str(root / 'server.log')
        write_private(agent, plistlib.dumps(dict(Label=label, ProgramArguments=command,
                       EnvironmentVariables={'HOME': str(home),
                                             'PATH': '/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin'},
                       RunAtLoad=True, KeepAlive={'SuccessfulExit': False},
                       StandardOutPath=logfile, StandardErrorPath=logfile)))
        domain = f'gui/{os.getuid()}'
        if subprocess.run(['launchctl', 'print', domain], stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL).returncode:
            domain = f'user/{os.getuid()}'
        # A healthy existing service owns the same config and should keep running.
        if subprocess.run(['launchctl', 'print', f'{domain}/{label}'], stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL).returncode:
            subprocess.run(['launchctl', 'enable', f'{domain}/{label}'], check=True)
            subprocess.run(['launchctl', 'bootstrap', domain, str(agent)], check=True)


def healthy(local, release_id):
    try:
        info = json.loads(curl(local + '/api/environment'))
        return info.get('version') == release_id.rsplit('-', 1)[0] and info.get('id')
    except ValueError:
        return False


def service_diagnostics(system, root, channel):
    if system == 'linux' and shutil.which('journalctl'):
        out = subprocess.run(
            ['journalctl', '--user', '-u', unit_name(channel), '-n', '25', '--no-pager'],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, check=False).stdout.strip()
        if out:
            return '\nRecent service logs:\n' + out
    logfile = root / 'server.log'
    if logfile.is_file():
        lines = logfile.read_text(errors='replace').splitlines()[-25:]
        if lines:
            return '\nRecent service logs:\n' + '\n'.join(lines)
    return ''


def wait_for_ui(local, release_id, child, system='linux', root=None, channel='stable'):
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        if child is not None and child.poll() is not None:
            detail = service_diagnostics(system, root, channel) if root else ''
            raise ValueError('Minarbot launcher exited during startup.' + detail)
        if healthy(local, release_id):
            return
        time.sleep(.5)
    detail = service_diagnostics(system, root, channel) if root else ''
    raise ValueError('Minarbot did not become healthy. Check the user service logs.' + detail)


def ask_launcher(data, request):
    """One request over the running launcher's private control socket, as the server sends it."""
    path = (data / 'launcher-socket').read_bytes().decode()
    with socket.socket(socket.AF_UNIX) as stream:
        stream.settimeout(15)
        stream.connect(path)
        stream.sendall((json.dumps(request) + '\n').encode())
        reply = b''
        while not reply.endswith(b'\n') and len(reply) <= 65536:
            chunk = stream.recv(65536)
            if not chunk:
                break
            reply += chunk
    value = json.loads(reply)
    require(isinstance(value, dict) and not value.get('error'),
            f'The Minarbot launcher refused the update: {value.get("error") if isinstance(value, dict) else value}')
    return value


def update(local, data, running, target, child):
    """Hands the staged release `target` to the launcher that serves `running`, which snapshots
    the data, tries the release and keeps it only when it starts, and waits for the result."""
    version = target.rsplit('-', 1)[0]
    request = str(uuid4())
    ask_launcher(data, {'type': 'apply', 'id': request, 'target': target, 'version': version})
    print(f'Updating Minarbot {running.rsplit("-", 1)[0]} to {version}...', flush=True)
    deadline = time.monotonic() + 600
    while time.monotonic() < deadline:
        require(child is None or child.poll() is None, 'Minarbot launcher exited during the update.')
        attempt = {}
        with contextlib.suppress(ValueError, OSError):
            attempt = ask_launcher(data, {'type': 'status'}).get('lastAttempt') or {}
        if attempt.get('id') == request and attempt.get('status') in ('rolled-back', 'failed'):
            raise ValueError(f'Minarbot {version} did not start, so {running.rsplit("-", 1)[0]} '
                             f'keeps running: {attempt.get("reason") or "no reason given"}')
        # The new server answers before the launcher keeps it, and serves the app
        # only once the launcher has.
        if attempt.get('id') == request and attempt.get('status') == 'done' and healthy(local, target):
            with contextlib.suppress(ValueError):
                curl(local + '/api/machines')
                return
        time.sleep(.5)
    raise ValueError(f'Minarbot did not finish the update to {version}. Check the user service logs.')


def pair(local, args):
    machines = json.loads(curl(local + '/api/machines'))
    for machine in machines.get('machines', []):
        if machine.get('origin') == args.source:
            require(machine.get('pairingState') == 'paired', 'Unpair the incomplete connection before retrying.')
            return
    environment = json.loads(curl(local + '/api/environment'))
    require(urlsplit(args.source).scheme != 'https' or urlsplit(environment['origin']).scheme == 'https',
            "Set this machine's reachable HTTPS address in MINARBOT_ALLOWED_ORIGINS before pairing.")
    require(not args.public_origin or args.public_origin == environment['origin'],
            'The running Minarbot uses a different HTTPS origin. Check launcher.env before pairing.')
    name = args.name or platform.node()
    curl(local + '/api/environment', body={'id': str(uuid4()), 'name': name}, origin=local)
    reply = json.loads(curl(args.source + '/api/install/pairing-code', body={}, token=args.token))
    code = reply.get('code', '')
    require(re.fullmatch(r'[A-Z0-9]{12}', code), 'Source returned an invalid pairing code.')
    curl(local + '/api/machines', body={'id': str(uuid4()), 'origin': args.source, 'code': code},
         origin=local)


def ssh_paths(home, root, config, channel='stable'):
    return root, config.parent, home / '.config/systemd/user' / unit_name(channel)


def ssh_release(home, root, config, args, system, arch, base):
    paths = ssh_paths(home, root, config, args.channel)
    marker = config.parent / '.ssh-install'
    lock = home / '.local/share/.minarbot-ssh-install.lock'
    lock.parent.mkdir(parents=True, exist_ok=True)
    with os.fdopen(os.open(lock, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)) as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        if args.ssh_finish or args.ssh_rollback:
            if not marker.is_file() or marker.read_text() != (args.ssh_finish or args.ssh_rollback):
                require(not args.ssh_finish, 'SSH install marker is missing.')
                return
            if args.ssh_finish:
                marker.unlink()
            else:
                ssh_cleanup(paths)
            return
        with socket.socket() as listener:
            try:
                listener.bind(('127.0.0.1', args.port))
            except OSError:
                raise SystemExit(34) from None
        if any(os.path.lexists(path) for path in paths):
            raise SystemExit(36)
        if subprocess.run(['systemctl', '--user', 'show-environment'], stdout=subprocess.DEVNULL,
                          stderr=subprocess.DEVNULL).returncode:
            raise SystemExit(35)
        config.parent.mkdir(parents=True, mode=0o700)
        write_private(marker, args.ssh_install.encode())
        try:
            release_id, port, command, _, _ = local_install(root, config, args, system, arch, base)
            service(home, root, system, command, args.channel)
            wait_for_ui(f'http://127.0.0.1:{port}', release_id, None, system, root, args.channel)
        except BaseException:
            ssh_cleanup(paths)
            raise


def ssh_cleanup(paths):
    root, config, unit = paths
    if unit.is_file():
        subprocess.run(['systemctl', '--user', 'disable', '--now', unit.name], check=True)
        unit.unlink()
        subprocess.run(['systemctl', '--user', 'daemon-reload'], check=True)
    for path in (root, config):
        if path.is_dir():
            shutil.rmtree(path)


def interrupted(_signal, _frame):
    raise SystemExit('SSH install interrupted.')


def browser_hint(system, arch):
    """Returns a closing hint when no supported browser is found (or only snap Chromium on Linux)."""
    names = ('google-chrome', 'google-chrome-stable', 'chromium', 'chromium-browser', 'brave-browser')
    if system == 'macos':
        apps = (
            '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
            '/Applications/Chromium.app/Contents/MacOS/Chromium',
            '/Applications/Brave Browser.app/Contents/MacOS/Brave Browser',
        )
        if any(os.path.isfile(p) and os.access(p, os.X_OK) for p in apps) or any(shutil.which(n) for n in names):
            return None
        return ('Browser panel and agent browser tools need Chrome, Chromium, or Brave in /Applications '
                '(for example brew install --cask google-chrome).')

    def is_snap(path, real):
        if path.startswith('/snap/') or real.startswith('/snap/') or real.startswith('/var/lib/snapd/'):
            return True
        try:
            if os.path.getsize(real) <= 8192:
                with open(real, 'rb') as stream:
                    data = stream.read(8192)
                if data.startswith(b'#!'):
                    text = data.decode('utf-8', 'ignore')
                    return any(tok in text for tok in ('/snap/bin/', 'snap run', 'snap install', 'snapd'))
        except OSError:
            pass
        return False

    found_any = False
    found_html_preview = False
    candidates = [f'/usr/bin/{n}' for n in names] + [p for n in names if (p := shutil.which(n))] + ['/snap/bin/chromium']
    for candidate in candidates:
        if not (os.path.isfile(candidate) and os.access(candidate, os.X_OK)):
            continue
        found_any = True
        real = os.path.realpath(candidate)
        if not is_snap(candidate, real) and (real.startswith('/usr/') or real.startswith('/opt/google/chrome/')):
            found_html_preview = True
            break

    if found_html_preview:
        return None

    distro = ''
    with contextlib.suppress(OSError):
        distro = Path('/etc/os-release').read_text(errors='ignore').lower()
    is_ubuntu = 'id=ubuntu' in distro or 'id_like=ubuntu' in distro or 'id_like="ubuntu' in distro
    chrome_cmd = (
        "sudo sh -c 'set -eu; d=$(mktemp -d /tmp/minarbot-chrome.XXXXXX); "
        "trap \"rm -r -- \\\"$d\\\"\" EXIT; "
        "curl -fsSL --proto =https --proto-redir =https --connect-timeout 15 --max-time 180 "
        "-o \"$d/google-chrome-stable.deb\" "
        "https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb; "
        "printf \"!<arch>\\n\" | cmp -s -n 8 - \"$d/google-chrome-stable.deb\" "
        "|| { echo \"Downloaded file is not a valid Debian package.\" >&2; exit 1; }; "
        "chmod 0755 \"$d\"; chmod 0644 \"$d/google-chrome-stable.deb\"; "
        "DEBIAN_FRONTEND=noninteractive apt-get update; "
        "DEBIAN_FRONTEND=noninteractive apt-get install -y -- \"$d/google-chrome-stable.deb\"'"
    )
    if found_any:
        if is_ubuntu and arch == 'x86_64':
            return ('A browser is installed, but HTML preview cannot use snap Chromium: '
                    f'install Google Chrome with: {chrome_cmd}')
        return ('A browser is installed, but HTML preview needs Google Chrome or a non-snap Chromium under /usr.')

    if is_ubuntu and arch == 'x86_64':
        return ('Browser panel, agent browser tools, and HTML preview need Chrome or Chromium '
                "(Ubuntu's apt chromium package is a snap that HTML preview rejects). "
                f'Install Google Chrome with: {chrome_cmd}')
    if shutil.which('apt-get') and not is_ubuntu:
        return ("Browser panel, agent browser tools, and HTML preview need Chrome or Chromium: "
                "run sudo sh -c 'DEBIAN_FRONTEND=noninteractive apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y chromium'.")
    if shutil.which('dnf'):
        return 'Browser panel, agent browser tools, and HTML preview need Chrome or Chromium: run sudo dnf install -y chromium.'
    if shutil.which('pacman'):
        return 'Browser panel, agent browser tools, and HTML preview need Chrome or Chromium: run sudo pacman -S --needed --noconfirm chromium.'
    if shutil.which('zypper'):
        return 'Browser panel, agent browser tools, and HTML preview need Chrome or Chromium: run sudo zypper --non-interactive install chromium.'
    return ('Browser panel, agent browser tools, and HTML preview need Chrome or Chromium: '
            'install Google Chrome (google-chrome-stable) or your system\'s non-snap chromium package.')


def main():
    parser = argparse.ArgumentParser(description='Install Minarbot and optionally pair with another machine.')
    parser.add_argument('--source')
    parser.add_argument('--token')
    parser.add_argument('--token-stdin', action='store_true', help=argparse.SUPPRESS)
    parser.add_argument('--name')
    parser.add_argument('--channel', choices=('stable', 'nightly'), default='stable')
    parser.add_argument('--port', type=int)
    parser.add_argument('--public-origin')
    parser.add_argument('--no-open', action='store_true')
    parser.add_argument('--serve', action='store_true', help=argparse.SUPPRESS)  # Legacy copied commands.
    parser.add_argument('--wsl', action='store_true', help=argparse.SUPPRESS)
    parser.add_argument('--tag', help=argparse.SUPPRESS)
    parser.add_argument('--archive', type=Path, help=argparse.SUPPRESS)
    parser.add_argument('--archive-sha256', help=argparse.SUPPRESS)
    ssh = parser.add_mutually_exclusive_group()
    for operation in ('install', 'finish', 'rollback'):
        ssh.add_argument('--ssh-' + operation, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.token_stdin:
        require(args.token is None, 'Choose one install token input.')
        with os.fdopen(3, encoding='ascii') as stream:
            args.token = stream.read(49).rstrip('\n')
    else:
        os.close(3)
    require(bool(args.source) == bool(args.token), 'Pass both --source and --token to pair.')
    if args.source:
        require(valid_origin(args.source), 'Source must be an exact HTTPS origin (HTTP only on loopback).')
        require(re.fullmatch(r'bsi_[A-Za-z0-9_-]{43}', args.token), 'Install token is invalid.')
    require(not args.public_origin or valid_origin(args.public_origin)
            and args.public_origin.startswith('https://') and ',' not in args.public_origin,
            'Public origin must be an exact HTTPS origin.')
    require(args.port is None or 1 <= args.port <= 65535, 'Invalid port.')
    require(args.tag is None or re.fullmatch('v' + VERSION, args.tag), 'Invalid release tag.')
    require(args.archive is None or (args.tag and args.wsl), 'Embedded archive requires WSL and a release tag.')
    require(args.archive_sha256 is None or (args.archive and re.fullmatch(r'[a-f0-9]{64}', args.archive_sha256)),
            'Embedded digest requires a bundled archive.')
    home = Path(os.environ.get('HOME', ''))
    require(home.is_absolute(), 'HOME must be absolute.')
    system = {'Linux': 'linux', 'Darwin': 'macos'}.get(platform.system())
    arch = {'x86_64': 'x86_64', 'arm64': 'aarch64', 'aarch64': 'aarch64'}.get(platform.machine())
    require(system and arch and (not args.wsl or system == 'linux'), 'Unsupported installation platform.')
    require(shutil.which('curl'), 'curl is required.')
    base = os.environ.get('MINARBOT_RELEASE_BASE', RELEASES).rstrip('/')
    if base != RELEASES:
        fixture = urlsplit(base)
        require(fixture.scheme == 'http' and fixture.hostname in ('127.0.0.1', '::1')
                and not fixture.username and not fixture.password and not fixture.query
                and not fixture.fragment, 'Release base override must use loopback HTTP.')
    suffix = '-nightly' if args.channel == 'nightly' else ''
    root, config = home / f'.local/share/minarbot{suffix}', home / f'.config/minarbot{suffix}/launcher.json'
    ssh_id = args.ssh_install or args.ssh_finish or args.ssh_rollback
    if ssh_id:
        require(system == 'linux' and re.fullmatch('[0-9a-f-]{36}', ssh_id)
                and not args.source and (not args.ssh_install or args.port), 'Invalid SSH install request.')
        signal.signal(signal.SIGHUP, interrupted)
        signal.signal(signal.SIGTERM, interrupted)
        ssh_release(home, root, config, args, system, arch, base)
        return
    release_id, port, command, staged, data = local_install(root, config, args, system, arch, base)
    local = f'http://127.0.0.1:{port}'
    child = None
    try:
        if args.wsl:
            if not healthy(local, release_id):
                child = subprocess.Popen(command)
        else:
            service(home, root, system, command, args.channel)
        wait_for_ui(local, release_id, child, system, root, args.channel)
        if staged:
            update(local, data, release_id, staged, child)
            release_id = staged
        if args.source:
            pair(local, args)
        print(f'Minarbot {release_id} is ready at {local}', flush=True)
        if system == 'linux' and not os.path.isfile('/usr/bin/bwrap'):
            print('Sandboxed agents need bubblewrap: install it with your package manager '
                  '(for example sudo apt install bubblewrap).', flush=True)
        hint = browser_hint(system, arch)
        if hint:
            print(hint, flush=True)
        opener = 'open' if system == 'macos' else 'xdg-open'
        if not args.no_open and not args.wsl and shutil.which(opener):
            with contextlib.suppress(OSError):
                subprocess.Popen([opener, local], stdin=subprocess.DEVNULL,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        if child is not None:
            raise SystemExit(child.wait())
    finally:
        if child is not None and child.poll() is None:
            child.terminate()
            child.wait()


try:
    main()
except (ValueError, OSError, subprocess.CalledProcessError, TypeError, KeyError, RuntimeError) as error:
    raise SystemExit(f'Minarbot install failed. {error}') from None
PY
