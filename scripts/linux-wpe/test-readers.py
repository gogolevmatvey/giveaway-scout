#!/usr/bin/env python3
"""Offline Linux reader checks. --live explicitly tests the installed WPE
against both stores, never simulating a store response or an account session."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
RUNTIME = HERE.parents[1] / "src/GiveawayScout.Desktop/src-tauri/crates/giveaway-scout-runtime/src"
FANATICAL = "https://www.fanatical.com/en/all-games"
EPIC = "https://store.epicgames.com/browse?category=Game&priceTier=tierDiscouted&sortBy=currentPrice&sortDir=ASC"
SPEC = importlib.util.spec_from_file_location("reader", HERE / "chromium-reader.py")
reader = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(reader)


class Policy(unittest.TestCase):
    def test_destination(self):
        self.assertTrue(reader.allowed(EPIC, EPIC))
        self.assertTrue(reader.allowed("https://store.epicgames.com/en-US/browse", EPIC))
        self.assertTrue(reader.allowed(FANATICAL + "?s=1", FANATICAL))
        for url in [
            "https://store.epicgames.com:444/browse",
            "https://user@store.epicgames.com/browse",
            "https://example.com/browse",
            "http://store.epicgames.com/browse",
            "https://store.epicgames.com/en-US/",
            "file:///browse",
        ]:
            self.assertFalse(reader.allowed(url, EPIC))
        login = "https://www.epicgames.com/id/api/login"
        self.assertFalse(reader.allowed(login, EPIC))
        self.assertTrue(reader.allowed(login, EPIC, True))
        self.assertFalse(reader.allowed(login, FANATICAL, True))
        self.assertFalse(reader.allowed(FANATICAL + "/a", FANATICAL))

    def test_document_status_and_redirect_limits(self):
        browser = object.__new__(reader.Browser)
        browser.target = EPIC
        browser.frame = "top"
        browser.navigation_count = 0
        request = {"frameId": "top", "request": {"url": EPIC}}
        self.assertTrue(browser.document(request))
        for code in (200, 302):
            self.assertTrue(browser.document(dict(request, responseStatusCode=code)))
        for code in (403, 404, 429, 500):
            self.assertFalse(browser.document(dict(request, responseStatusCode=code)))
        self.assertFalse(browser.document(dict(request, frameId="other")))
        self.assertFalse(browser.document(dict(request, responseErrorReason="Failed")))
        login = dict(request, request={"url": "https://www.epicgames.com/id/api/login"})
        self.assertFalse(browser.document(login))
        self.assertTrue(browser.document(dict(login, redirectedRequestId="previous")))
        self.assertFalse(browser.document(dict(login, responseStatusCode=200)))
        self.assertTrue(browser.document(dict(login, responseStatusCode=302)))
        browser.navigation_count = 10
        self.assertFalse(browser.document(request))

    def test_final_origin(self):
        browser = object.__new__(reader.Browser)
        browser.target = FANATICAL
        counter = 0

        def fake(method, **params):
            nonlocal counter
            if method == "Page.getFrameTree":
                counter += 1
                url = FANATICAL if counter <= 2 else "https://example.com/"
                return {"frameTree": {"frame": {"id": 2, "loaderId": 4, "url": url}}}
            if method == "Target.createTarget":
                return {"targetId": 1}
            if method == "Target.attachToTarget":
                return {"sessionId": 3}
            if method == "Page.createIsolatedWorld":
                return {"executionContextId": 5}
            if method == "Runtime.evaluate":
                return {"result": {"value": {"status": "loaded"}}}
            return {}

        browser.call = fake
        with patch.object(reader.time, "sleep"):
            self.assertEqual(browser.read("fixture"), 65)


def inspect(url, script):
    with tempfile.TemporaryDirectory() as home:
        env = {"HOME": home, "XDG_RUNTIME_DIR": home, "LANG": "C.UTF-8", "PATH": "/usr/bin:/bin"}
        completed = subprocess.run(
            ["/usr/lib/giveaway-scout/wpe-reader", url, "35000"],
            env=env, input=script, text=True, cwd=home, stdout=subprocess.PIPE,
            timeout=38, check=True,
        )
        final_url, raw = completed.stdout.split("\n", 1)
        if not reader.allowed(final_url, url) or len(raw.encode()) > 65537:
            raise ValueError("unexpected page")
        return json.loads(raw)


def live(country):
    for order in ["Top Discount", "Price: Low to High"]:
        script = (RUNTIME / "fanatical_page/catalog.js").read_text().replace("__ORDER__", order)
        data = inspect(FANATICAL, script)
        if data.get("status") != "loaded" or data.get("order") != order or data.get("games", 0) < 12:
            raise ValueError("incomplete Fanatical catalogue")
        print("Fanatical", order, "OK")
    query = (RUNTIME / "epic_catalog/discounts.graphql").read_text()
    script = (RUNTIME / "epic_catalog/reader.js").read_text().replace("__QUERY__", json.dumps(query))
    data = inspect(EPIC, script.replace("__INPUT__", json.dumps({"country": country})))
    if data.get("status") != "loaded" or data.get("country") != country or not isinstance(data.get("offers"), list):
        raise ValueError("incomplete Epic catalogue")
    print("Epic", country, "OK")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--live", metavar="COUNTRY")
    args = parser.parse_args()
    if not unittest.main(argv=[__file__], exit=False).result.wasSuccessful():
        raise SystemExit(1)
    if args.live:
        if not (len(args.live) == 2 and args.live.isascii() and args.live.isalpha() and os.geteuid() != 0):
            parser.error("--live requires a two-letter store country and an unprivileged user")
        live(args.live.upper())
