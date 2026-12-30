import unittest
from unittest.mock import patch

from login import Client, MusicReadOnly, Request


class Permissions(unittest.TestCase):
    @patch.object(Request, "post")
    def test_device_scope(self, post):
        post.return_value = dict(device_code="fake", user_code="test",
                                 expires_in=300, interval=5,
                                 verification_url="https://oauth.yandex.ru/device")
        Client(request=MusicReadOnly()).request_device_code()
        data = post.call_args.kwargs["data"]
        self.assertEqual(data["scope"], "music:read")
        self.assertNotIn("optional_scope", data)

    @patch.object(Request, "post")
    def test_extra_permissions(self, post):
        post.return_value = {"scope": "music:read music:write"}
        with self.assertRaises(ValueError):
            MusicReadOnly().post("https://oauth.yandex.ru/token", data={})
