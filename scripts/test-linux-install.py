"""Exercise deployment and account creation without touching the host's services."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[1]
BASH = sys.argv[1] if len(sys.argv) > 1 else 'bash'


def shell_path(path):
    if os.name == 'nt':
        return subprocess.check_output([BASH, '-c', 'cygpath -u "$1"', 'probe', str(path)],
                                       text=True).strip()
    return path.as_posix()


STUB = '''#!/bin/sh
tool=${0##*/}
case "$tool:$*" in
    uname:*) echo Linux; exit;;
    id:*) echo 0; exit;;
    getent:*) exit 0;;
    'systemctl:show --property=Version --value') printf '%s\\n' "$PROBE_VERSION"; exit;;
esac
{
    printf '%s' "$tool"
    printf '\\t%s' "$@"
    printf '\\n'
} >> "$PROBE_STATE/commands"
if [ "$tool" = install ]; then
    last=
    for arg do
        source=$last
        last=$arg
    done
    case "$last" in
        */ctalk-server.service) cp "$source" "$PROBE_STATE/installed.unit";;
        */server.env|*/pgpass) cp "$source" "$PROBE_STATE/${last##*/}";;
    esac
fi
'''


def run_case(version, expected_mode):
    with TemporaryDirectory(prefix='ctalk-systemd-test-') as directory:
        work = Path(directory).resolve()
        deploy = work / 'deploy/linux'
        shutil.copytree(ROOT / 'deploy/linux', deploy)
        shutil.copyfile(ROOT / '.env.example', work / '.env.example')
        install = deploy / 'install.sh'
        text = install.read_text(encoding='utf8').replace(
            'passfile=/etc/ctalk/pgpass', 'passfile="$PROBE_STATE/pgpass"', 1,
        ).replace('[ ! -e /etc/ctalk/server.env ]', '[ ! -e "$PROBE_STATE/server.env" ]', 1)
        install.write_text(text, encoding='utf8', newline='\n')
        mock = work / 'mock'
        mock.mkdir()
        for name in ('uname', 'id', 'getent', 'systemctl', 'install', 'mv', 'chmod', 'chown', 'systemd-run'):
            path = mock / name
            path.write_text(STUB, encoding='utf8', newline='\n')
            path.chmod(0o755)
        binary = work / 'ctalk-server'
        binary.write_text('#!/bin/sh\nexit 0\n', encoding='utf8', newline='\n')
        binary.chmod(0o755)
        env = dict(os.environ, PROBE_VERSION=version, PROBE_STATE=shell_path(work))

        def call(script, *extra):
            return subprocess.run([BASH, '-c', 'export PATH="$1:$PATH"; shift; exec sh "$@"',
                                   'probe', shell_path(mock), shell_path(deploy / script), *extra],
                                  env=env, text=True, capture_output=True, timeout=15)

        setup = call('install.sh', shell_path(binary))
        account = call('create-user.sh', 'fixture', 'Fixture Operator', 'ADMIN')
        trace = work / 'commands'
        if expected_mode is None:
            assert setup.returncode != 0 and account.returncode != 0
            assert 'requires systemd 240' in setup.stderr and not trace.exists()
            return

        assert setup.returncode == account.returncode == 0, (setup.stderr, account.stderr)
        assert f'with {expected_mode} PostgreSQL' in setup.stdout
        records = [line.split('\t') for line in trace.read_text().splitlines()]
        staged = '/usr/local/bin/ctalk-server.next'
        assert records.index(['install', '-D', '-o', 'root', '-g', 'root', '-m', '0755', '--',
                              shell_path(binary), staged]) < records.index(['mv', '-f', '--', staged,
                                                                           '/usr/local/bin/ctalk-server'])
        unit = (work / 'installed.unit').read_text()
        args = next(row[1:] for row in records if row[0] == 'systemd-run')
        assert args[-3:] == ['fixture', 'Fixture Operator', 'ADMIN']
        assert [row for row in records if row[0] == 'systemctl'] == [['systemctl', 'daemon-reload']]
        if expected_mode == 'direct':
            owner = 'ctalk'
            assert 'LoadCredential' not in unit and '%d/' not in unit
            assert f'PGPASSFILE={env["PROBE_STATE"]}/pgpass' in unit
            assert '--setenv=PGPASSFILE=/etc/ctalk/pgpass' in args
            assert not any('LoadCredential' in arg for arg in args)
        else:
            owner = 'root'
            assert unit == (ROOT / 'deploy/linux/ctalk-server.service').read_text()
            assert 'PGPASSFILE=/run/credentials/ctalk-server.service/postgres-pgpass' in unit
            assert '--property=LoadCredential=postgres-pgpass:/etc/ctalk/pgpass' in args
            assert '--setenv=PGPASSFILE=/run/credentials/ctalk-bootstrap.service/postgres-pgpass' in args
        assert ['install', '-o', owner, '-g', owner, '-m', '0600', '/dev/null',
                env['PROBE_STATE'] + '/pgpass'] in records

        files = [work / 'pgpass', work / 'server.env']
        saved = [b'fixture pgpass content\n', b'# fixture config\n']
        for path, content in zip(files, saved):
            path.write_bytes(content)
        trace.write_text('')
        repeat = call('install.sh', shell_path(binary))
        assert repeat.returncode == 0, repeat.stderr
        assert [path.read_bytes() for path in files] == saved
        records = [line.split('\t') for line in trace.read_text().splitlines()]
        assert ['chmod', '0600', env['PROBE_STATE'] + '/pgpass'] in records
        assert ['chown', f'{owner}:{owner}', env['PROBE_STATE'] + '/pgpass'] in records


for release, mode in [('239', None), ('240', 'direct'), ('245.4-4ubuntu3.24', 'direct'),
                      ('246.6', 'direct'), ('247', 'credential'), ('v252.38-1~deb12u1', 'credential'),
                      ('unknown', None)]:
    run_case(release, mode)
    print(f'PASS systemd {release}: {mode or "reject before changes"}')
