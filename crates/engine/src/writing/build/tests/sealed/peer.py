"""Reads messages with Python's email package, which knows nothing about us.

Prints one JSON object per file: every header field as Python understands it, and all parts with their type, name,
Content-ID and content.
"""

import base64
import json
import sys
from email import policy
from email.parser import BytesParser

LISTS = ("from", "reply-to", "to", "cc", "bcc", "disposition-notification-to")
REPEATED = ("hp-outer", "autocrypt-gossip")


def value(name, field):
    if name == "disposition-notification-to":
        # Python does not know that these are addresses.
        field = policy.default.header_factory("to", str(field))
    if name in LISTS and hasattr(field, "addresses"):
        return [[a.display_name, a.addr_spec] for a in field.addresses]
    if name == "date":
        return int(field.datetime.timestamp())
    return str(field)


for path in sys.argv[1:]:
    with open(path, "rb") as f:
        message = BytesParser(policy=policy.default).parse(f)
    parts = []
    for part in message.walk():
        assert not part.defects, (path, part.defects)
        # The bodies of an attached message are its own.
        if part.is_multipart() and part.get_content_type() != "message/rfc822":
            continue
        if part.get_content_type() == "message/rfc822":
            data = part.get_payload(0).as_bytes(policy=policy.SMTP)
        else:
            data = part.get_payload(decode=True)
        parts.append({
            "type": part.get_content_type(),
            "name": part.get_filename(),
            "id": str(part["Content-ID"]) if part["Content-ID"] else None,
            "inline": part.get_content_disposition() == "inline",
            "data": base64.b64encode(data).decode(),
        })
    header = {}
    for name, field in message.items():
        name = name.lower()
        assert not field.defects or name == "content-type", (path, name, field.defects)
        if name not in REPEATED:
            assert name not in header, (path, "twice: " + name)
            header[name] = value(name, field)
    body = {kind: message.get_body((kind,)) for kind in ("plain", "html")}
    print(json.dumps({
        "type": message.get_content_type(),
        "header": header,
        "outer": [str(v) for v in message.get_all("HP-Outer", [])],
        "gossip": [str(v).split(";")[0] for v in message.get_all("Autocrypt-Gossip", [])],
        "text": body["plain"].get_content() if body["plain"] else None,
        "html": body["html"].get_content() if body["html"] else None,
        "parts": parts,
    }))
