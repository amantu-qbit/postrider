"""Opens sanitised documents in Chromium and WebKitGTK, the engines that will show them.

`documents.json` in the directory given is a list of HTML fragments. A page puts each of them into a
frame of its own, under a policy that forbids everything and reports what was attempted, and compares
the tree the browser has built with the text that was written. Behind them it opens some that are bad on
purpose: if it does not notice what is wrong with each of these, its silence about the others means nothing.
"""

import json
import os
import re
import shutil
import socket
import subprocess
import sys
import time
import urllib.request

# What has to be noticed, and in which document.
BAD = [
    ["script-src", "<img src=\"data:,\" onerror=\"alert(1)\">"],
    ["script-src", "<script>alert(1)</script>"],
    ["a link to javascript:", "<a href=\"javascript:alert(1)\">x</a>"],
    ["img-src", "<img src=\"https://x.org/a.png\">"],
    ["style-src", "<style>@import \"https://x.org/a.css\";</style>"],
    ["p is fixed", "<p style=\"position:fixed\">x</p>"],
    ["another tree", "<p>a<p>b"],
    ["(foreign)", "<svg></svg>"],
    ["attributes of the page", "<body bgcolor=\"red\">"],
    ["the button", "<style>summary{display:none}</style><details class=\"pr-quote\"><summary>x</summary>y</details>"],
    ["the button", "<style>*{opacity:0}</style><details class=\"pr-quote\"><summary>x</summary>y</details>"],
]

# What cannot come from the elements around it.
LOOK = "display opacity float clear overflow-x overflow-y margin-top margin-left padding-top padding-left"
LOOK += " border-top-width border-left-width min-width max-width min-height max-height background-color"
LOOK += " background-image box-shadow outline-style transform clip-path filter content-visibility z-index"

PAGE = r"""<!doctype html><meta charset="utf-8"><title>working</title><body><script>
const VOID = new Set(["area", "br", "col", "hr", "img", "wbr"]);
const problems = [];
const noticed = BAD.map(() => "");
const report = (i, what) => {
  const bad = i - GOOD;
  if (bad >= 0) noticed[bad] += what + "\n";
  else if (problems.length < 50) problems.push(`${i}: ${what}`);
};
const escape = s => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
  .replace(/"/g, "&quot;").replace(/\u00a0/g, "&nbsp;");

function write(node) {
  if (node.nodeType === 3) {
    return node.parentNode.localName === "style" ? node.data : escape(node.data);
  }
  if (node.nodeType !== 1) return `<!--${node.nodeType}-->`;
  let out = "<" + node.localName;
  for (const a of node.attributes) out += ` ${a.name}="${escape(a.value)}"`;
  out += ">";
  if (node.namespaceURI !== "http://www.w3.org/1999/xhtml") out += "(foreign)";
  const first = node.firstChild;
  if (node.localName === "pre" && first && first.nodeType === 3 && first.data.startsWith("\n")) out += "\n";
  for (const child of node.childNodes) out += write(child);
  return VOID.has(node.localName) ? out : out + `</${node.localName}>`;
}

const HEAD = `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; `
  + `img-src app: data: cid:; style-src 'unsafe-inline'; script-src 'nonce-own'"><script nonce="own">`
  + `document.addEventListener("securitypolicyviolation", e => parent.blocked(frameElement, e.effectiveDirective + " " + e.blockedURI));`
  + `alert = confirm = prompt = print = () => parent.blocked(frameElement, "a script ran");</`
  + `script></head><body>`;
// The button that unfolds a quote belongs to the app. The style sheet of a message may not touch it.
function checkButtons(i, page, view) {
  const parts = [...page.querySelectorAll("details.pr-quote, details.pr-quote > summary")];
  const look = () => parts.map(e => LOOK.map(name => name + ":" + view.getComputedStyle(e).getPropertyValue(name)));
  const theirs = look();
  for (const sheet of page.styleSheets) sheet.disabled = true;
  look().forEach((own, n) => {
    const other = theirs[n].filter((value, p) => value !== own[p]);
    if (other.length) report(i, "the button has " + other);
  });
}
window.blocked = (frame, what) => report(frame.dataset.number, what);

function open(i) {
  return new Promise(resolve => {
    const frame = document.createElement("iframe");
    frame.dataset.number = i;
    frame.onload = () => setTimeout(() => {
      const page = frame.contentDocument;
      if (page.URL !== "about:srcdoc") report(i, "left the page");
      if (page.head.children.length !== 2) report(i, "something moved into the head");
      let seen = "";
      for (const child of page.body.childNodes) seen += write(child);
      if (seen !== DOCUMENTS[i]) report(i, "another tree: " + JSON.stringify(seen.slice(0, 2000)));
      if (page.body.attributes.length || page.documentElement.attributes.length) report(i, "attributes of the page");
      for (const link of page.links) {
        if (!/^(pr-link|https?|mailto|tel):$/.test(link.protocol)) report(i, "a link to " + link.href);
      }
      for (const e of page.body.querySelectorAll("*")) {
        const style = frame.contentWindow.getComputedStyle(e);
        if (style.position !== "static") report(i, `${e.localName} is ${style.position}`);
      }
      checkButtons(i, page, frame.contentWindow);
      frame.remove();
      resolve();
    }, 0);
    frame.srcdoc = HEAD + DOCUMENTS[i] + "</body></html>";
    document.body.append(frame);
  });
}

async function work(next) { for (let i; (i = next()) < DOCUMENTS.length;) await open(i); }
let n = 0;
Promise.all(Array.from({ length: 8 }, () => work(() => n++))).then(() => {
  BAD.forEach(([what, html], i) => {
    if (!noticed[i].includes(what)) problems.push(`"${what}" was not noticed in ${html}, only: ${noticed[i]}`);
  });
  const pre = document.createElement("pre");
  pre.id = "result";
  pre.textContent = JSON.stringify({ documents: GOOD, problems });
  document.body.append(pre);
  document.title = "done";
});
</script>"""


def chromium(url, directory):
    program = next((p for p in ("chromium", "google-chrome", "chrome") if shutil.which(p)), None)
    if not program:
        return None
    command = [program, "--headless=new", "--no-sandbox", "--disable-gpu", f"--user-data-dir={directory}/chromium"]
    command += ["--no-first-run", "--disable-background-networking", "--allow-file-access-from-files"]
    # Without a proxy no address can be reached, which is the point.
    command += ["--proxy-server=127.0.0.1:1", "--virtual-time-budget=3600000", "--dump-dom", url]
    # Some minutes, but a quarter of an hour while other builds take the processors.
    output = subprocess.run(command, capture_output=True, timeout=1800).stdout.decode()
    found = re.search(r'<pre id="result">(.*?)</pre>', output, re.S)
    if not found:
        return {"documents": 0, "problems": ["no result: " + output[-500:]]}
    text = found[1].replace("&lt;", "<").replace("&gt;", ">").replace("&nbsp;", "\u00a0").replace("&amp;", "&")
    return json.loads(text)


def webkit(url, directory):
    if not (shutil.which("WebKitWebDriver") and shutil.which("xvfb-run")):
        return None
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    environment = {**os.environ, "HOME": directory, "http_proxy": "http://127.0.0.1:1", "https_proxy": "http://127.0.0.1:1"}
    driver = subprocess.Popen(
        ["xvfb-run", "-a", "WebKitWebDriver", f"--port={port}"],
        env=environment,
        start_new_session=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    direct = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def call(method, path, body=None):
        data = None if body is None else json.dumps(body).encode()
        headers = {"Content-Type": "application/json"}
        request = urllib.request.Request(f"http://127.0.0.1:{port}{path}", data, headers, method=method)
        with direct.open(request, timeout=300) as answer:
            return json.load(answer)["value"]

    try:
        for attempt in range(100):
            try:
                call("GET", "/status")
                break
            except OSError:
                time.sleep(0.1)
        browser = "/usr/lib/x86_64-linux-gnu/webkit2gtk-4.1/MiniBrowser"
        options = {"webkitgtk:browserOptions": {"binary": browser, "args": ["--automation"]}}
        session = call("POST", "/session", {"capabilities": {"alwaysMatch": options}})["sessionId"]
        try:
            call("POST", f"/session/{session}/url", {"url": url})
            for attempt in range(9000):
                if call("GET", f"/session/{session}/title") == "done":
                    break
                time.sleep(0.2)
            script = "return document.getElementById('result').textContent"
            return json.loads(call("POST", f"/session/{session}/execute/sync", {"script": script, "args": []}))
        finally:
            call("DELETE", f"/session/{session}")
    finally:
        os.killpg(driver.pid, 15)
        driver.wait()


def main(directory):
    with open(os.path.join(directory, "documents.json"), encoding="utf-8") as f:
        documents = json.load(f)

    def literal(value):
        # Inside of a script, only this could end it. Everything unusual is escaped already.
        return json.dumps(value).replace("<", "\\u003c")

    values = {"DOCUMENTS": documents + [html for _, html in BAD], "GOOD": len(documents), "BAD": BAD}
    values["LOOK"] = LOOK.split()
    constants = "".join(f"const {name} = {literal(value)};\n" for name, value in values.items())
    page = os.path.join(directory, "check.html")
    with open(page, "w", encoding="utf-8") as f:
        f.write(PAGE.replace("const VOID", constants + "const VOID", 1))
    failed, tried = False, 0
    for browser in (chromium, webkit):
        started = time.monotonic()
        result = browser(f"file://{page}", directory)
        if result is None:
            print(f"{browser.__name__}: not installed")
            continue
        tried += 1
        failed |= bool(result["problems"]) or result["documents"] == 0
        print(f"{browser.__name__}: {result['documents']} documents in {time.monotonic() - started:.0f} s")
        print("\n".join(result["problems"]))
    sys.exit(1 if failed else 0 if tried else 3)


main(sys.argv[1])
