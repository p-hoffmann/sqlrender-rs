#!/usr/bin/env python3
"""Replace the SqlRender jar inside a Spring Boot executable jar (WebAPI 3) with another jar.

Usage: swap_sqlrender.py <WebAPI.jar in> <WebAPI.jar out> <replacement jar>

Every BOOT-INF/lib/SqlRender-*.jar entry is removed, the replacement is stored (uncompressed, as
Spring Boot requires for nested jars) under BOOT-INF/lib/ with its own file name, and the
classpath and layers indexes are updated to match. Exactly one SqlRender jar must be present.
"""

import os
import re
import sys
import zipfile

SQLRENDER = re.compile(r"^BOOT-INF/lib/SqlRender-[^/]*\.jar$")
INDEXES = ("BOOT-INF/classpath.idx", "BOOT-INF/layers.idx")


def main(src, dst, replacement):
    new_name = "BOOT-INF/lib/" + os.path.basename(replacement)
    with zipfile.ZipFile(src) as zin:
        old = [i.filename for i in zin.infolist() if SQLRENDER.match(i.filename)]
        if len(old) != 1:
            sys.exit(f"expected one SqlRender jar in {src}, found {old}")
        old_name = old[0]
        with zipfile.ZipFile(dst, "w") as zout:
            for info in zin.infolist():
                if info.filename == old_name:
                    with open(replacement, "rb") as f:
                        data = f.read()
                    entry = zipfile.ZipInfo(new_name, date_time=info.date_time)
                    entry.compress_type = zipfile.ZIP_STORED
                    entry.external_attr = info.external_attr
                    zout.writestr(entry, data)
                    continue
                data = zin.read(info.filename)
                if info.filename in INDEXES:
                    text = data.decode("utf-8")
                    if old_name not in text and info.filename == INDEXES[0]:
                        sys.exit(f"{old_name} is not in {info.filename}")
                    data = text.replace(old_name, new_name).encode("utf-8")
                zout.writestr(info, data)
    print(f"{old_name} -> {new_name}")


if __name__ == "__main__":
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    main(*sys.argv[1:])
