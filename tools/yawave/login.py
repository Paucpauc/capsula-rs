"""One-time pairing from a trusted laptop. No token files or command-line secrets."""
import logging
import subprocess
import sys

from yandex_music import Client
from yandex_music.utils.request import Request


class MusicReadOnly(Request):
    """Never request the default Android app permissions."""
    def post(self, url, data=None, **kwargs):
        if url == "https://oauth.yandex.ru/device/code":
            data = dict(data, scope="music:read")
            data.pop("optional_scope", None)
        elif url != "https://oauth.yandex.ru/token":
            raise ValueError("unexpected OAuth endpoint")
        response = super().post(url, data=data, **kwargs)
        if url.endswith("/token") and "scope" in response:
            if set(response["scope"].split()) != {"music:read"}:
                raise ValueError("unexpected token scope")
        return response


def show(code):
    print("https://oauth.yandex.ru/device", code.user_code, code.expires_in, flush=True)

def main(host):
    logging.disable(logging.CRITICAL)
    try:
        result = Client(request=MusicReadOnly()).device_auth(on_code=show, device_name="Capsula Mini - yawave")
        if not result or not result.access_token:
            return 1
        return subprocess.run(
            ["ssh", "-T", "-p", "2222", "-o", "StrictHostKeyChecking=yes",
             "-o", "ConnectTimeout=8", "--", host, "/home/capsula-rs/capsula-agent --import-wave-token"],
            input=result.access_token.encode(), check=False).returncode
    except Exception as exc:
        print("Pairing failed:", type(exc).__name__, file=sys.stderr)
        return 1

if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
