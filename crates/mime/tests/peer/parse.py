"""Prints what Python's email package finds in the messages of a directory.

The output has the same form as the one written by tests/messages.rs.
"""

import email
import email.policy
import email.utils
import os
import sys


def leaves(part, prefix):
    if part.get_content_maintype() == "multipart" and part.is_multipart():
        for i, child in enumerate(part.get_payload(), 1):
            yield from leaves(child, f"{prefix}.{i}" if prefix else str(i))
    else:
        yield prefix or "1", part


def content(part, raw):
    if part.get_content_type() == "message/rfc822":
        return part.get_payload(0).as_bytes(policy=email.policy.SMTP.clone(refold_source="none"))
    if part.is_multipart():
        # Python takes delivery reports apart, we do not.
        inner = [p.as_bytes(policy=email.policy.SMTP) for p in part.get_payload()]
        return b"".join(inner)
    return part.get_payload(decode=True) or b""


def quote(s):
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def main(directory):
    out = sys.stdout
    out.reconfigure(encoding="utf-8", errors="replace")
    for name in sorted(n[:-4] for n in os.listdir(directory) if n.endswith(".eml")):
        with open(os.path.join(directory, name + ".eml"), "rb") as f:
            raw = f.read()
        m = email.message_from_bytes(raw, policy=email.policy.default)
        out.write(f"== {name}\n")
        for id, part in leaves(m, ""):
            data = content(part, raw)
            total = 0
            for b in data:
                total = (total * 31 + b) & 0xFFFFFFFF
            filename = part.get_filename() or ""
            out.write(f"{id} {part.get_content_type()} {quote(filename)} {len(data)} {total}\n")
        try:
            date = int(m["date"].datetime.timestamp())
        except Exception:
            date = 0
        out.write(f"date {date}\n")
        out.write(f"subject {m['subject'] or ''}\n")
        for field in ("from", "to", "cc"):
            for value in m.get_all(field, []):
                try:
                    addresses = value.addresses
                except Exception as e:
                    out.write(f"{type(e).__name__}\n")
                    continue
                for a in addresses:
                    out.write(f"{quote(a.display_name)} {a.addr_spec}\n")


main(sys.argv[1])
