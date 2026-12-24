#!/usr/bin/env python3
"""Changes settings and accounts of Stalwart through its JMAP interface.

    stalwart-admin.py URL ADMIN PASSWORD apply REQUESTS.json
        The file, or standard input for "-", is a list of requests, each a list of [method, arguments].
        The position of a call within its request is its id, for back-references.
    stalwart-admin.py URL ADMIN PASSWORD prune DAYS
        Deletes the users that tests have made (see Testbed::user_on) and that are older than this.
"""

import base64
import json
import re
import sys
import time
import urllib.request

url, admin, password, command, argument = sys.argv[1:]


def call(calls):
    """Returns the arguments of all answers, or ends the program if one of them is an error."""
    calls = [[method, args, str(i)] for i, (method, args) in enumerate(calls)]
    body = {"using": ["urn:ietf:params:jmap:core", "urn:stalwart:jmap"], "methodCalls": calls}
    request = urllib.request.Request(
        f"{url}/jmap/",
        data=json.dumps(body).encode(),
        headers={
            "Content-Type": "application/json",
            "Authorization": "Basic " + base64.b64encode(f"{admin}:{password}".encode()).decode(),
        },
    )
    answers = json.load(urllib.request.urlopen(request, timeout=30))["methodResponses"]
    failures = []
    for name, result, call_id in answers:
        if name == "error":
            failures.append(f"{calls[int(call_id)][0]}: {json.dumps(result)}")
        for key in ("notCreated", "notUpdated", "notDestroyed"):
            for what, why in (result.get(key) or {}).items():
                failures.append(f"{name} {what}: {json.dumps(why)}")
    if len(answers) != len(calls):
        failures.append(f"{len(calls)} calls, {len(answers)} answers")
    if failures:
        sys.exit("\n".join(failures))
    return [result for _, result, _ in answers]


def apply(path):
    for calls in json.load(sys.stdin if path == "-" else open(path, encoding="utf-8")):
        call(calls)


def prune(days):
    # The hexadecimal number in the middle is the time in milliseconds.
    name = re.compile(r".*-([0-9a-f]{11})-[0-9a-f]+-[0-9a-f]+")
    oldest = (time.time() - days * 86400) * 1000
    ids = call([["x:Account/query", {}]])[0]["ids"]
    for start in range(0, len(ids), 200):
        some = ids[start : start + 200]
        found = call([["x:Account/get", {"ids": some, "properties": ["name"]}]])[0]["list"]
        made = ((account["id"], name.fullmatch(account["name"])) for account in found)
        old = [account for account, match in made if match and int(match[1], 16) < oldest]
        if old:
            call([["x:Account/set", {"destroy": old}]])


{"apply": apply, "prune": lambda days: prune(float(days))}[command](argument)
