#!/usr/bin/env python3
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import fake_phone


class ServeTest(unittest.TestCase):
    def test_a_running_phone_has_no_temporary_folder_left(self):
        with tempfile.TemporaryDirectory() as folder:
            clip = Path(folder) / "clip.h264"
            clip.write_bytes(b"\x00\x00\x00\x01\x09\xf0frame")
            with patch.object(tempfile, "tempdir", folder):
                _, _, stop = fake_phone.serve(clip, host="127.0.0.1", presence=False, ports=(0, 0))
            self.addCleanup(stop)
            self.assertEqual([p.name for p in Path(folder).iterdir()], ["clip.h264"])


if __name__ == "__main__":
    unittest.main()
