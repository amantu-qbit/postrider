#!/usr/bin/env python3
"""Makes authorities.der from Mozilla's list of certificate authorities.

    python3 -I authorities.py certdata.txt nssckbi.h > authorities.der

Both files are in lib/ckfw/builtins of NSS, which https://github.com/mozilla-firefox/firefox has under
security/nss. The result has the certificates that Mozilla trusts to issue certificates for mail: a few
lines about where they come from, an empty line, and the certificates in DER, one after the other.
"""

import datetime
import hashlib
import re
import sys


def objects(text):
    """The objects in the file as dictionaries from the name of an attribute to its value."""
    lines = iter(text.splitlines())
    found = {}
    for line in lines:
        words = line.split(None, 2)
        if not words or not words[0].startswith("CKA_"):
            continue
        name, kind = words[0], words[1]
        if name == "CKA_CLASS" and found:
            yield found
            found = {}
        if kind == "MULTILINE_OCTAL":
            octal = ""
            for line in lines:
                if line.strip() == "END":
                    break
                octal += line
            found[name] = bytes(int(n, 8) for n in re.findall(r"\\([0-7]{3})", octal))
        else:
            found[name] = words[2] if len(words) > 2 else ""
    if found:
        yield found


def main():
    data = open(sys.argv[1], "rb").read()
    version = re.search(r'NSS_BUILTINS_LIBRARY_VERSION "([0-9.]+)"', open(sys.argv[2]).read()).group(1)
    certificates, trusted = {}, set()
    for o in objects(data.decode("utf-8")):
        key = (o.get("CKA_ISSUER"), o.get("CKA_SERIAL_NUMBER"))
        if o["CKA_CLASS"] == "CKO_CERTIFICATE":
            certificates[key] = o
        elif o.get("CKA_TRUST_EMAIL_PROTECTION") == "CKT_NSS_TRUSTED_DELEGATOR":
            trusted.add(key)
    chosen = []
    for key, o in certificates.items():
        if key not in trusted:
            continue
        # Mozilla stops trusting what this one issued after some day. The program cannot make such a
        # difference, so the authority is left out, and what it issued has to be verified by hand.
        if isinstance(o.get("CKA_NSS_EMAIL_DISTRUST_AFTER"), bytes):
            print("left out:", o.get("CKA_LABEL"), file=sys.stderr)
            continue
        chosen.append(o["CKA_VALUE"])
    chosen.sort(key=lambda der: hashlib.sha256(der).digest())
    header = (
        "Certificate authorities that Mozilla trusts for mail.\n"
        f"Source: certdata.txt of NSS, list {version}, SHA-256 {hashlib.sha256(data).hexdigest()}\n"
        f"Reduced by authorities.py on {datetime.date.today().isoformat()}: {len(chosen)} certificates in DER\n"
        "This Source Code Form is subject to the terms of the Mozilla Public License, v. 2.0. If a copy of the MPL\n"
        "was not distributed with this file, You can obtain one at https://mozilla.org/MPL/2.0/.\n\n"
    )
    out = sys.stdout.buffer
    out.write(header.encode())
    for der in chosen:
        out.write(der)
    print(len(chosen), "certificates,", sum(map(len, chosen)), "bytes", file=sys.stderr)


main()
