"""Reads messages from the builder with Python's email package.

Prints one JSON object per file: headers as Python understands them, and each leaf part with its
type, name and the hash of its decoded content.
"""

import hashlib
import json
import sys
from email import policy
from email.parser import BytesParser

for path in sys.argv[1:]:
    with open(path, "rb") as f:
        m = BytesParser(policy=policy.default).parse(f)
    assert not m.defects, (path, m.defects)
    parts = []
    for p in m.walk():
        assert not p.defects, (path, p.defects)
        for name, value in p.items():
            assert not value.defects or name.lower() == "content-type", (path, name, value.defects)
        if p.is_multipart():
            continue
        data = p.get_payload(decode=True)
        parts.append({
            "type": p.get_content_type(),
            "name": p.get_filename(),
            "id": p["Content-ID"],
            "sha256": hashlib.sha256(data).hexdigest(),
        })
    body = m.get_body(("plain",))
    print(json.dumps({
        "from": [[a.display_name, a.addr_spec] for a in m["From"].addresses],
        "to": [[a.display_name, a.addr_spec] for a in m["To"].addresses],
        "cc": [[a.display_name, a.addr_spec] for a in m["Cc"].addresses],
        "subject": m["Subject"],
        "date": int(m["Date"].datetime.timestamp()),
        "references": str(m["References"]).split() if m["References"] else [],
        "parts": parts,
        "text": body.get_content() if body else None,
    }))
