#!/usr/bin/env python3
"""The parts of the testbed that no mail server provides.

* An OAuth 2.0 authorization server that says yes to everything (http and https).
* Relays for ports the servers do not offer by themselves. Some copy bytes and tell Dovecot, with a
  PROXY header, which port the client came through; Dovecot then behaves accordingly: LOGINDISABLED
  before TLS, no STARTTLS at all, an expired certificate, and so on. Others put a clear-text port in
  front of a TLS port of Stalwart, which never accepts passwords without TLS.
* A second HTTPS port for Stalwart whose JMAP session names the host and port that the client used.

Standard library only. Usage: helper.py CONFIG.json
"""

import asyncio
import base64
import hashlib
import html
import json
import secrets
import signal
import ssl
import sys
import time
import urllib.parse

CONFIG = json.load(open(sys.argv[1], encoding="utf-8"))
HOST = CONFIG["host"]
PASSWORD = CONFIG["password"]
MAX_REQUEST = 256 * 1024
ACCESS_LIFETIME = 3600
REFRESH_LIFETIME = 30 * 24 * 3600

# Tokens
#
# A token says in clear text who it is for and until when it is valid, so the test library can make
# one without asking, and tokens outlive a restart of this process. There is nothing to protect:
# every account here has the same published password.
#
#   tb1.<a|r>.<base64url(user)>.<expiry, Unix seconds>.<nonce>


def b64(data: bytes) -> str:
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def unb64(text: str) -> bytes:
    return base64.urlsafe_b64decode(text + "=" * (-len(text) % 4))


def make_token(kind: str, user: str, lifetime: int) -> str:
    return f"tb1.{kind}.{b64(user.encode())}.{int(time.time()) + lifetime}.{secrets.token_hex(8)}"


revoked: set[str] = set()


def token_user(token: str, kind: str):
    """The user and expiry of a valid token, or None."""
    parts = token.split(".")
    if len(parts) != 5 or parts[0] != "tb1" or parts[1] != kind or token in revoked:
        return None
    try:
        user, expires = unb64(parts[2]).decode(), int(parts[3])
    except ValueError:
        return None
    return (user, expires) if expires > time.time() else None


# OAuth endpoints

# code -> what it was issued for. A code works once.
codes: dict[str, dict] = {}


def oauth_error(status: int, error: str, description: str):
    return status, {"error": error, "error_description": description}, {}


def grant(user: str, scope: str, lifetime: int):
    return (
        200,
        {
            "access_token": make_token("a", user, lifetime),
            "token_type": "Bearer",
            "expires_in": lifetime,
            "refresh_token": make_token("r", user, REFRESH_LIFETIME),
            "scope": scope,
        },
        {"Cache-Control": "no-store"},
    )


def lifetime_of(params: dict) -> int:
    """Tests that wait for a token to expire ask for a short one."""
    try:
        return max(1, int(params.get("testbed_lifetime", ACCESS_LIFETIME)))
    except ValueError:
        return ACCESS_LIFETIME


def authorize(params: dict):
    redirect = params.get("redirect_uri", "")
    parsed = urllib.parse.urlsplit(redirect)
    if parsed.hostname not in ("127.0.0.1", "localhost", "::1") and parsed.scheme in ("http", "https", ""):
        return oauth_error(400, "invalid_request", "redirect_uri has to be a loopback address")

    def back(answer: dict):
        if "state" in params:
            answer["state"] = params["state"]
        answer["iss"] = CONFIG["issuer"]
        query = urllib.parse.parse_qsl(parsed.query, keep_blank_values=True) + list(answer.items())
        target = urllib.parse.urlunsplit(parsed._replace(query=urllib.parse.urlencode(query)))
        return 302, f"<a href='{html.escape(target)}'>continue</a>", {"Location": target}

    if params.get("response_type") != "code":
        return back({"error": "unsupported_response_type"})
    if params.get("code_challenge_method", "plain") != "S256" or not params.get("code_challenge"):
        return back({"error": "invalid_request", "error_description": "PKCE with S256 is required"})
    user = params.get("login_hint", "")
    if not user or user.startswith("denied"):
        return back({"error": "access_denied", "error_description": "The user said no"})
    code = secrets.token_urlsafe(24)
    codes[code] = {
        "user": user,
        "challenge": params["code_challenge"],
        "redirect_uri": redirect,
        "client_id": params.get("client_id", ""),
        "scope": params.get("scope", "mail"),
        "lifetime": lifetime_of(params),
        "expires": time.time() + 60,
    }
    return back({"code": code})


def token(params: dict):
    kind = params.get("grant_type")
    if kind == "authorization_code":
        c = codes.pop(params.get("code", ""), None)
        if c is None or c["expires"] < time.time():
            return oauth_error(400, "invalid_grant", "The code is unknown, used or expired")
        challenge = b64(hashlib.sha256(params.get("code_verifier", "").encode()).digest())
        if challenge != c["challenge"]:
            return oauth_error(400, "invalid_grant", "code_verifier does not match")
        if params.get("redirect_uri") != c["redirect_uri"] or params.get("client_id", "") != c["client_id"]:
            return oauth_error(400, "invalid_grant", "redirect_uri or client_id differs")
        return grant(c["user"], c["scope"], c["lifetime"])
    if kind == "refresh_token":
        old = params.get("refresh_token", "")
        found = token_user(old, "r")
        if found is None:
            return oauth_error(400, "invalid_grant", "The refresh token is not valid")
        # Rotation, as public clients get it from most providers: the old one stops working.
        revoked.add(old)
        return grant(found[0], params.get("scope", "mail"), lifetime_of(params))
    if kind == "password":
        if params.get("password") != PASSWORD or not params.get("username"):
            return oauth_error(400, "invalid_grant", "Wrong user name or password")
        return grant(params["username"], params.get("scope", "mail"), lifetime_of(params))
    return oauth_error(400, "unsupported_grant_type", "Unknown grant_type")


def introspect(params: dict):
    found = token_user(params.get("token", ""), "a")
    if found is None:
        return 200, {"active": False}, {}
    return 200, {"active": True, "username": found[0], "exp": found[1], "scope": "mail"}, {}


def revoke(params: dict):
    revoked.add(params.get("token", ""))
    return 200, {}, {}


def metadata(_params: dict):
    base = CONFIG["issuer"]
    return (
        200,
        {
            "issuer": base,
            "authorization_endpoint": f"{base}/authorize",
            "token_endpoint": f"{base}/token",
            "introspection_endpoint": f"{base}/introspect",
            "revocation_endpoint": f"{base}/revoke",
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["none"],
            "scopes_supported": ["mail", "offline_access"],
            "authorization_response_iss_parameter_supported": True,
        },
        {},
    )


ROUTES = {
    ("GET", "/.well-known/oauth-authorization-server"): metadata,
    ("GET", "/.well-known/openid-configuration"): metadata,
    ("GET", "/authorize"): authorize,
    ("POST", "/token"): token,
    ("POST", "/introspect"): introspect,
    ("POST", "/revoke"): revoke,
}


async def read_request(reader):
    """One HTTP/1.1 request as (method, path, parameters, keep-alive), or None at the end."""
    try:
        head = await reader.readuntil(b"\r\n\r\n")
    except asyncio.IncompleteReadError:
        return None
    lines = head.decode("latin-1").split("\r\n")
    method, target, _ = lines[0].split(" ", 2)
    headers = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        headers[name.strip().lower()] = value.strip()
    length = int(headers.get("content-length", "0"))
    if length > MAX_REQUEST:
        raise ValueError("request too large")
    body = await reader.readexactly(length)
    url = urllib.parse.urlsplit(target)
    params = dict(urllib.parse.parse_qsl(url.query, keep_blank_values=True))
    if headers.get("content-type", "").startswith("application/json"):
        params.update(json.loads(body))
    else:
        params.update(urllib.parse.parse_qsl(body.decode(), keep_blank_values=True))
    return method, url.path, params, headers.get("connection", "").lower() != "close"


async def http(reader, writer):
    try:
        keep = True
        while keep:
            request = await read_request(reader)
            if request is None:
                break
            method, path, params, keep = request
            route = ROUTES.get((method, path))
            status, body, headers = route(params) if route else (404, {"error": "not_found"}, {})
            if isinstance(body, str):
                kind, data = "text/html; charset=utf-8", body.encode()
            else:
                kind, data = "application/json", json.dumps(body).encode()
            reason = {200: "OK", 302: "Found", 400: "Bad Request", 404: "Not Found"}[status]
            head = [f"HTTP/1.1 {status} {reason}", f"Content-Type: {kind}", f"Content-Length: {len(data)}"]
            head += [f"{k}: {v}" for k, v in headers.items()]
            if not keep:
                head.append("Connection: close")
            writer.write("\r\n".join(head).encode() + b"\r\n\r\n" + data)
            await writer.drain()
    except (OSError, ValueError, asyncio.IncompleteReadError, asyncio.LimitOverrunError):
        pass
    finally:
        writer.close()


# Relays


async def copy(reader, writer):
    try:
        while data := await reader.read(256 * 1024):
            writer.write(data)
            await writer.drain()
        if writer.can_write_eof():
            writer.write_eof()
        else:
            # TLS cannot be closed in one direction only.
            writer.close()
    except OSError:
        # One side is gone, so the other has to go as well.
        writer.close()


def relay(r: dict):
    context = None
    if r.get("tls"):
        context = ssl.create_default_context(cafile=CONFIG["ca"])

    async def handle(reader, writer):
        try:
            up_reader, up_writer = await asyncio.open_connection(HOST, r["target"], ssl=context)
        except OSError:
            writer.close()
            return
        if "pretend" in r:
            address, port = r["pretend"]
            source_port = writer.get_extra_info("peername")[1]
            up_writer.write(f"PROXY TCP4 198.51.100.7 {address} {source_port} {port}\r\n".encode())
        try:
            await asyncio.gather(copy(reader, up_writer), copy(up_reader, writer))
        finally:
            up_writer.close()
            writer.close()

    return handle


# JMAP on any port
#
# A JMAP session object contains absolute URLs, so a client that comes through a proxy such as
# `lag` would leave it with its second request. This port answers requests for the session with the
# address from the client's Host header in place of the real one, and passes on everything else,
# including event streams and WebSockets.


async def read_head(reader):
    try:
        return await reader.readuntil(b"\r\n\r\n")
    except asyncio.IncompleteReadError as e:
        if e.partial:
            raise
        return b""


def header(head: bytes, name: bytes) -> bytes:
    for line in head.split(b"\r\n")[1:]:
        key, _, value = line.partition(b":")
        if key.strip().lower() == name:
            return value.strip()
    return b""


async def copy_body(head, reader, writer):
    """What follows a request head: a body with a length or in chunks, or nothing."""
    if header(head, b"transfer-encoding").lower() == b"chunked":
        while True:
            line = await reader.readuntil(b"\r\n")
            size = int(line.split(b";")[0], 16)
            writer.write(line + await reader.readexactly(size + 2))
            await writer.drain()
            if size == 0:
                return
    left = int(header(head, b"content-length") or 0)
    while left:
        data = await reader.read(min(left, 256 * 1024))
        if not data:
            raise ConnectionResetError
        left -= len(data)
        writer.write(data)
        await writer.drain()


async def jmap(reader, writer):
    settings = CONFIG["jmap"]
    try:
        up_reader, up_writer = await asyncio.open_connection(HOST, settings["target"])
    except OSError:
        writer.close()
        return
    # Host headers of requests for the session that have not been answered yet.
    sessions: list[bytes] = []

    async def requests():
        while head := await read_head(reader):
            if head.split(b" ", 2)[1].split(b"?")[0] in (b"/jmap/session", b"/.well-known/jmap"):
                sessions.append(header(head, b"host"))
            up_writer.write(head)
            if header(head, b"upgrade"):
                # From here on it is a WebSocket.
                return await copy(reader, up_writer)
            await copy_body(head, reader, up_writer)

    async def responses():
        while data := await up_reader.read(256 * 1024):
            if sessions:
                # Clients wait for one answer before they ask the next question, so these bytes are
                # the start of the answer to the request that was noted last.
                while (answer := rewritten(data, settings["public"].encode(), sessions[0])) is None:
                    more = await up_reader.read(256 * 1024)
                    if not more:
                        return
                    data += more
                sessions.pop(0)
                data = answer
            writer.write(data)
            await writer.drain()

    tasks = [asyncio.create_task(requests()), asyncio.create_task(responses())]
    await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
    for task in tasks:
        task.cancel()
    await asyncio.gather(*tasks, return_exceptions=True)
    up_writer.close()
    writer.close()


def rewritten(answer: bytes, old: bytes, new: bytes):
    """The HTTP response with one address in place of the other, or None if it is incomplete."""
    head, end, body = answer.partition(b"\r\n\r\n")
    if not end or len(body) < int(header(head, b"content-length") or 0):
        return None
    body = body.replace(old, new)
    lines = [line for line in head.replace(old, new).split(b"\r\n") if not line.lower().startswith(b"content-length:")]
    lines.append(b"content-length: %d" % len(body))
    return b"\r\n".join(lines) + end + body


async def main():
    servers = [await asyncio.start_server(http, HOST, CONFIG["http_port"])]
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(CONFIG["certificate"], CONFIG["key"])
    context.set_alpn_protocols(["http/1.1"])
    servers.append(await asyncio.start_server(http, HOST, CONFIG["https_port"], ssl=context))
    servers.append(await asyncio.start_server(jmap, HOST, CONFIG["jmap"]["listen"], ssl=context))
    for r in CONFIG["relays"]:
        servers.append(await asyncio.start_server(relay(r), HOST, r["listen"], backlog=256))
    stop = asyncio.Event()
    for name in (signal.SIGTERM, signal.SIGINT):
        asyncio.get_running_loop().add_signal_handler(name, stop.set)
    await stop.wait()


asyncio.run(main())
