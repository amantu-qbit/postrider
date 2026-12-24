"""Prints which parts Dovecot sees in the messages of a directory, as IMAP sections.

The second argument is an empty directory for its files. No server is started: `doveadm` reads the
messages itself, in a user namespace because Dovecot never opens the mail of root.
"""

import os
import shutil
import subprocess
import sys


def parse(text):
    """The structure as nested lists. Literals are not needed for our messages."""
    stack, i = [[]], 0
    while i < len(text):
        c = text[i]
        if c == "(":
            stack.append([])
        elif c == ")":
            done = stack.pop()
            stack[-1].append(done)
        elif c == '"':
            value, i = "", i + 1
            while text[i] != '"':
                i += text[i] == "\\"
                value += text[i]
                i += 1
            stack[-1].append(value)
        elif c != " ":
            end = i
            while end < len(text) and text[end] not in " ()":
                end += 1
            stack[-1].append(text[i:end])
            i = end
            continue
        i += 1
    return stack[0]


def leaves(node, prefix, nested=False):
    if isinstance(node[0], list):
        for i, child in enumerate((c for c in node if isinstance(c, list) and is_part(c)), 1):
            yield from leaves(child, f"{prefix}.{i}" if prefix else str(i), nested)
        return
    id = prefix or "1"
    mime = f"{node[0]}/{node[1]}".lower()
    yield nested, id, mime
    if mime == "message/rfc822":
        inner = node[8]
        yield from leaves(inner, id if isinstance(inner[0], list) else f"{id}.1", True)


def is_part(node):
    """Parameters follow after the parts of a multipart."""
    if not node:
        return False
    return is_part(node[0]) if isinstance(node[0], list) else len(node) >= 7


def main(messages, scratch):
    if not (shutil.which("doveadm") and shutil.which("unshare")):
        print("no doveadm", file=sys.stderr)
        sys.exit(3)
    names = sorted(n[:-4] for n in os.listdir(messages) if n.endswith(".eml"))
    for folder in ("mail/cur", "mail/new", "mail/tmp", "home"):
        os.makedirs(os.path.join(scratch, folder))
    for i, name in enumerate(names, 1):
        shutil.copyfile(f"{messages}/{name}.eml", f"{scratch}/mail/cur/{1000 + i}.{i}:2,")
    config = os.path.join(scratch, "dovecot.conf")
    with open(config, "w") as f:
        f.write(
            f"base_dir = {scratch}/run\nlog_path = {scratch}/log\nssl = no\n"
            f"mail_location = maildir:{scratch}/mail:CONTROL={scratch}/control:INDEX={scratch}/index\n"
            "mail_uid = 1000\nmail_gid = 1000\n"
        )
    ask = ["unshare", "--user", "--map-user=1000", "--map-group=1000", "doveadm", "-c", config]
    environment = {"PATH": os.environ["PATH"], "USER": "reader", "HOME": f"{scratch}/home"}

    def run(*arguments):
        return subprocess.run([*ask, *arguments], env=environment, capture_output=True)

    def fetch(field, uid):
        """In this format the content comes as it is, between the name and a line break."""
        done = run("-f", "flow", "fetch", field, "mailbox", "INBOX", "uid", str(uid))
        if done.returncode != 0:
            return None
        return done.stdout.removeprefix(f"{field}=".encode()).removesuffix(b"\n")

    ready = run("mailbox", "status", "messages", "INBOX")
    if ready.stdout.split() != [b"INBOX", f"messages={len(names)}".encode()]:
        print(f"doveadm does not work here: {ready.stderr.decode()}", file=sys.stderr)
        sys.exit(3)
    for uid, name in enumerate(names, 1):
        print(f"== {name}")
        structure = fetch("imap.bodystructure", uid).decode("latin-1")
        # Those in attached messages come last.
        for nested, id, mime in sorted(leaves(parse(structure), ""), key=lambda part: part[0]):
            # Decoding an attached message would change what is in it.
            content = fetch(f"{'body' if mime.startswith('message/') else 'binary'}.{id}", uid)
            total = 0
            for b in content or b"":
                total = (total * 31 + b) & 0xFFFFFFFF
            # It does not decode what is damaged.
            seen = "?" if content is None else f"{len(content)} {total}"
            print(f"{'+ ' if nested else ''}{id} {mime} {seen}")


main(sys.argv[1], sys.argv[2])
