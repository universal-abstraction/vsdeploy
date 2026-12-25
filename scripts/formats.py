"""The versions of the published formats, read from the code that defines them.

The VM suites compare what the built `vsd` and `vsd-server` answer with the
checkout they were built from, so a version raised on purpose does not stop
them. That a change of a format raises its version is tested in Rust.
"""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def version(path, constant):
    source = (ROOT / path).read_text()
    found = re.findall(rf"(?m)^(?:pub(?:\(crate\))? )?const {constant}: \w+ = (\d+);", source)
    if len(found) != 1:
        raise RuntimeError(f"{path} should define {constant} once, found {found}")
    return int(found[0])


PROTOCOL = version("crates/vsdeploy-protocol/src/lib.rs", "PROTOCOL")
STORE = version("crates/vsdeploy-server-core/src/store/schema.rs", "SCHEMA")
CLI_JSON = version("crates/vsdeploy-cli/src/output.rs", "SCHEMA")
