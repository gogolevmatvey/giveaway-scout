#!/usr/bin/python3 -I
"""Chromium fallback for a missing WPE API. CDP over private inherited pipes only."""
import json
import os
import re
import signal
import sys
import time
from urllib.parse import urlsplit


def allowed(url, target, redirect=False):
    if not url or len(url) > 4096:
        return False
    parsed = urlsplit(url)
    if parsed.scheme != "https" or parsed.username is not None or parsed.password is not None or parsed.port not in (443, None):
        return False
    if target.startswith("https://www.fanatical.com/"):
        return parsed.hostname == "www.fanatical.com" and parsed.path.rstrip("/") == urlsplit(target).path
    if redirect and parsed.hostname == "www.epicgames.com" and parsed.path == "/id/api/login":
        return True
    if parsed.hostname != "store.epicgames.com":
        return False
    if redirect and parsed.path in ("/auth/login", "/auth/callback"):
        return True
    if "/browse?" in target:
        return re.fullmatch(r"/(?:[a-z]{2}(?:-[a-z]{2})?/)?browse/?", parsed.path, re.ASCII | re.I) is not None
    return parsed.path.rstrip("/") in ("", "/en-US")


class Browser:
    def __init__(self, path, target):
        self.target = target
        self.serial = 0
        self.navigation_count = 0
        self.session = None
        self.frame = None
        self.buffer = b""
        incoming, outgoing = os.pipe()
        answer, result = os.pipe()
        # posix_spawn duplicates only the browser's two pipe ends onto 3 and 4.
        # All original pipe descriptors are non-inheritable.
        self.pid = os.posix_spawn(path, [
            path, "--headless", "--remote-debugging-pipe", "--no-first-run",
            "--no-default-browser-check", "--disable-background-networking", "--disable-sync",
            "--disable-extensions", "--disable-notifications", "--disable-component-update",
            "--incognito", "--mute-audio", "--window-size=1200,860",
            "--user-data-dir=" + os.path.join(os.getcwd(), "chromium"), "about:blank",
        ], os.environ, file_actions=[
            (os.POSIX_SPAWN_DUP2, incoming, 3),
            (os.POSIX_SPAWN_DUP2, result, 4),
            (os.POSIX_SPAWN_OPEN, 1, os.devnull, os.O_WRONLY, 0),
        ])
        os.close(incoming)
        os.close(result)
        self.outgoing = os.fdopen(outgoing, "wb")
        self.answer = answer

    def send(self, method, params):
        self.serial += 1
        message = {"id": self.serial, "method": method, "params": params}
        if self.session and not method.startswith(("Target.", "Browser.")):
            message["sessionId"] = self.session
        self.outgoing.write(json.dumps(message).encode() + b"\0")
        self.outgoing.flush()
        return self.serial

    def receive(self):
        while b"\0" not in self.buffer:
            chunk = os.read(self.answer, 65536)
            if not chunk or len(self.buffer) > 1024 * 1024:
                raise ValueError("browser pipe")
            self.buffer += chunk
        raw, self.buffer = self.buffer.split(b"\0", 1)
        return json.loads(raw)

    def document(self, data):
        if data.get("frameId") != self.frame or "responseErrorReason" in data:
            return False
        url = data["request"]["url"]
        if "responseStatusCode" in data:
            code = data["responseStatusCode"]
            if code in (301, 302, 303, 307, 308):
                return allowed(url, self.target, True)
            return 200 <= code < 300 and allowed(url, self.target)
        self.navigation_count += 1
        return self.navigation_count <= 10 and allowed(
            url, self.target, bool(data.get("redirectedRequestId"))
        )

    def call(self, method, **params):
        request = self.send(method, params)
        while True:
            msg = self.receive()
            if "error" in msg:
                raise ValueError("browser error")
            if msg.get("id") == request:
                return msg["result"]
            data = msg.get("params", {})
            if msg.get("method") == "Page.javascriptDialogOpening":
                self.send("Page.handleJavaScriptDialog", {"accept": False})
            elif msg.get("method") == "Fetch.requestPaused":
                accept = self.document(data)
                action = "Fetch.continueRequest" if accept else "Fetch.failRequest"
                args = {} if accept else {"errorReason": "BlockedByClient"}
                self.send(action, {"requestId": data["requestId"], **args})

    def read(self, script):
        self.call("Browser.setDownloadBehavior", behavior="deny")
        target = self.call("Target.createTarget", url="about:blank")
        self.session = self.call("Target.attachToTarget", targetId=target["targetId"], flatten=True)["sessionId"]
        self.call("Page.enable")
        self.frame = self.call("Page.getFrameTree")["frameTree"]["frame"]["id"]
        self.call("Fetch.enable", patterns=[
            {"resourceType": "Document", "requestStage": stage}
            for stage in ("Request", "Response")
        ])
        if "errorText" in self.call("Page.navigate", url=self.target):
            return 68
        loader = world = None
        while True:
            time.sleep(0.25)
            frame = self.call("Page.getFrameTree")["frameTree"]["frame"]
            if frame["id"] != self.frame or not allowed(frame["url"], self.target):
                continue
            if loader != frame["loaderId"]:
                loader = frame["loaderId"]
                world = self.call("Page.createIsolatedWorld", frameId=self.frame, worldName="giveaway-scout")
            result = self.call("Runtime.evaluate", expression=script, contextId=world["executionContextId"],
                               returnByValue=True, userGesture=False)
            if "exceptionDetails" in result:
                return 65
            obj = result["result"].get("value")
            if obj is None or (isinstance(obj, dict) and "pending" in obj):
                continue
            current = self.call("Page.getFrameTree")["frameTree"]["frame"]
            if not isinstance(obj, dict) or frame["loaderId"] != current["loaderId"] or not allowed(current["url"], self.target):
                return 65
            value = json.dumps(obj, ensure_ascii=False, separators=(",", ":"), allow_nan=False)
            if len(value.encode()) > 65536:
                return 65
            print(current["url"])
            print(value)
            return 0

    def close(self):
        self.outgoing.close()
        os.close(self.answer)
        try:
            os.kill(self.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        os.waitpid(self.pid, 0)


def main():
    if len(sys.argv) != 3 or os.geteuid() == 0:
        return 65
    target, limit = sys.argv[1:]
    if not (re.fullmatch(r"https://www\.fanatical\.com/en/(?:all-games|game/[a-z0-9-]{1,256})", target)
            or target.startswith("https://store.epicgames.com/") and allowed(target, target)):
        return 65
    script = sys.stdin.read(65537)
    if not script or len(script) > 65536 or not 1 <= int(limit) <= 35000:
        return 65
    binary = next((name for name in ("/usr/bin/chromium", "/snap/bin/chromium", "/usr/bin/chromium-browser")
                   if os.access(name, os.X_OK)), None)
    if not binary:
        return 70

    def expired(signum, frame):
        raise TimeoutError()

    signal.signal(signal.SIGALRM, expired)
    signal.setitimer(signal.ITIMER_REAL, int(limit) / 1000)
    browser = Browser(binary, target)
    try:
        return browser.read(script)
    finally:
        browser.close()


if __name__ == "__main__":
    try:
        sys.exit(main())
    except TimeoutError:
        sys.exit(75)
    except (ValueError, KeyError, TypeError, OSError):
        sys.exit(70)
