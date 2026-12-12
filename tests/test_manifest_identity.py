"""Independent, host-only integrity tests on synthetic ordinary files.

These tests do not import or exercise any console runtime. They document
why an identical layout is not evidence of identical payload bytes.
"""
import hashlib
import tempfile
import unittest
from pathlib import Path


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


class ManifestIdentityTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        self.a, self.b = root / 'a', root / 'b'
        self.a.mkdir()
        self.b.mkdir()
        for folder in (self.a, self.b):
            (folder / 'index').write_bytes(b'0:8\n8:8\n')
            (folder / 'volume').write_bytes(b'0123456789abcdef')

    def test_exact_copies(self):
        for name in ('index', 'volume'):
            self.assertEqual(digest(self.a / name), digest(self.b / name))

    def test_same_index_and_size_different_payload(self):
        (self.b / 'volume').write_bytes(b'0123456789abcdeg')
        self.assertEqual(digest(self.a / 'index'), digest(self.b / 'index'))
        self.assertEqual((self.a / 'volume').stat().st_size,
                         (self.b / 'volume').stat().st_size)
        self.assertNotEqual(digest(self.a / 'volume'), digest(self.b / 'volume'))

    def test_different_index(self):
        (self.b / 'index').write_bytes(b'0:4\n4:12\n')
        self.assertNotEqual(digest(self.a / 'index'), digest(self.b / 'index'))

    def test_truncated_volume(self):
        (self.b / 'volume').write_bytes(b'01234567')
        self.assertNotEqual((self.a / 'volume').stat().st_size,
                            (self.b / 'volume').stat().st_size)
        self.assertNotEqual(digest(self.a / 'volume'), digest(self.b / 'volume'))


if __name__ == '__main__':
    unittest.main()
