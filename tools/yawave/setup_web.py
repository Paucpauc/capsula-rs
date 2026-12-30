"""Provision the same OAuth application as login.py. No user token is required."""
import json
import subprocess
import sys

from yandex_music._client.device_auth import _DEFAULT_CLIENT_ID, _DEFAULT_CLIENT_SECRET


def setup(host):
    config = json.dumps(dict(client_id=_DEFAULT_CLIENT_ID, client_secret=_DEFAULT_CLIENT_SECRET))
    subprocess.run(
        ["ssh", "-T", "-p", "2222", "-o", "StrictHostKeyChecking=yes",
         "-o", "ConnectTimeout=8", "--", host,
         "set -e; umask 077; cd /home/capsula-rs; "
         "tmp=$(mktemp .oauth.XXXXXX); cat > \"$tmp\"; "
         "test -s \"$tmp\"; mv \"$tmp\" yandex-app.json"],
        input=config.encode(), check=True)


if __name__ == "__main__":
    setup(sys.argv[1])
