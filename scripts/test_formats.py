"""The documents name the versions of the formats that the code writes.
Run: python3 -m unittest discover -s scripts"""

import re
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import formats  # noqa: E402  the module under test

# Where the current version stands, and every place there that names it.
NAMED = {
    "docs/contracts/protocol.md": [(r"session protocol, version (\d+)", formats.PROTOCOL)],
    "docs/contracts/store.md": [(r"Store format, schema (\d+)", formats.STORE)],
    "docs/guide/install.md": [
        (r"`0\.10\.0 protocol (\d+)`", formats.PROTOCOL),
        (r"Store main \S+, schema (\d+)", formats.STORE),
    ],
    "docs/guide/recipes.md": [(r'"schema": (\d+)', formats.CLI_JSON)],
    "docs/guide/troubleshooting.md": [(r'"schema": (\d+)', formats.CLI_JSON)],
    "docs/native-testing.md": [(r'"schema": (\d+)', formats.CLI_JSON)],
}


class Documents(unittest.TestCase):
    def test_name_the_current_versions(self):
        for path, patterns in NAMED.items():
            text = (formats.ROOT / path).read_text()
            for pattern, current in patterns:
                with self.subTest(path=path, pattern=pattern):
                    named = [int(number) for number in re.findall(pattern, text)]
                    self.assertTrue(named, "the place moved: correct NAMED")
                    self.assertEqual(set(named), {current})


if __name__ == "__main__":
    unittest.main()
