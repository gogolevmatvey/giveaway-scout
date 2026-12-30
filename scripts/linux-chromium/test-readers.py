#!/usr/bin/env python3
"""Offline Linux reader checks. --live explicitly tests the installed Chromium Snap
against both stores, never simulating a store response or an account session."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
RUNTIME = HERE.parents[1] / "src/GiveawayScout.Desktop/src-tauri/crates/giveaway-scout-runtime/src"
FANATICAL = "https://www.fanatical.com/en/all-games"
EPIC = "https://store.epicgames.com/en-US/"
EPIC_SLUG = "bunnyhop-a179fb"
SPEC = importlib.util.spec_from_file_location("reader", HERE / "chromium-reader.py")
reader = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(reader)


class Policy(unittest.TestCase):
    def test_destination(self):
        self.assertTrue(reader.allowed(EPIC, EPIC))
        self.assertTrue(reader.allowed("https://store.epicgames.com/", EPIC))
        self.assertTrue(reader.allowed(FANATICAL + "?s=1", FANATICAL))
        for url in [
            "https://store.epicgames.com:444/",
            "https://user@store.epicgames.com/",
            "https://example.com/",
            "http://store.epicgames.com/",
            "https://store.epicgames.com/browse",
            EPIC + "browse",
            EPIC + "p/" + EPIC_SLUG,
            "file:///",
        ]:
            self.assertFalse(reader.allowed(url, EPIC))
        login = "https://www.epicgames.com/id/api/login"
        self.assertFalse(reader.allowed(login, EPIC))
        self.assertTrue(reader.allowed(login, EPIC, True))
        self.assertFalse(reader.allowed(login, FANATICAL, True))
        self.assertFalse(reader.allowed(FANATICAL + "/a", FANATICAL))

    def test_epic_product(self):
        offer = {
            "id": "id", "countriesBlacklist": ["RU"], "countriesWhitelist": None,
            "price": {"totalPrice": {"originalPrice": 500, "discountPrice": 500, "currencyCode": "RON"}},
        }
        page = {"pageSlug": EPIC_SLUG, "mappings": {"offerId": "id", "offer": offer}}
        data = {"status": "loaded", "country": "RO", "mappings": [page]}
        with patch(__name__ + ".inspect", return_value=data) as probe:
            self.assertEqual(epic_product("RO"), "priced")
            url, script = probe.call_args.args
            self.assertEqual(url, EPIC)
            self.assertIn(json.dumps({"country": "RO", "slugs": [EPIC_SLUG]}), script)
            self.assertIn("price(country: $country)", script)
            with self.assertRaises(ValueError):
                epic_product("RU")
            data["country"] = "RU"
            offer["price"] = None
            self.assertEqual(epic_product("RU"), "restricted")
            page["mappings"]["offerId"] = "different"
            with self.assertRaises(ValueError):
                epic_product("RU")

    def test_document_status_and_redirect_limits(self):
        browser = object.__new__(reader.Browser)
        browser.target = EPIC
        browser.frame = "top"
        browser.navigation_count = 0
        request = {"frameId": "top", "request": {"url": EPIC}}
        self.assertTrue(browser.document(request))
        for code in (200, 302):
            self.assertTrue(browser.document(dict(request, responseStatusCode=code)))
        for code in (404, 500):
            self.assertFalse(browser.document(dict(request, responseStatusCode=code)))
            self.assertEqual(browser.failure, code)
        for code, failure in ((403, 77), (429, 78)):
            self.assertFalse(browser.document(dict(request, responseStatusCode=code)))
            self.assertEqual(browser.failure, failure)
            self.assertFalse(browser.document(dict(request, responseStatusCode=code,
                responseHeaders=[{"name": "Cf-Mitigated", "value": "challenge"}])))
            self.assertEqual(browser.failure, failure + 2)
        self.assertFalse(browser.document(dict(request, resourceType="Image")))
        self.assertFalse(browser.document(dict(request, frameId="other")))
        self.assertFalse(browser.document(dict(request, responseErrorReason="Failed")))
        login = dict(request, request={"url": "https://www.epicgames.com/id/api/login"})
        self.assertFalse(browser.document(login))
        self.assertTrue(browser.document(dict(login, redirectedRequestId="previous")))
        self.assertFalse(browser.document(dict(login, responseStatusCode=200)))
        self.assertTrue(browser.document(dict(login, responseStatusCode=302)))
        browser.navigation_count = 10
        self.assertFalse(browser.document(request))

    def check_origin_change(self, pending):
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
                value = {"pending": "title"} if pending else {"status": "loaded"}
                return {"result": {"value": value}}
            return {}

        browser.call = fake
        with patch.object(reader.time, "sleep"):
            self.assertEqual(browser.read("fixture"), 65)
        self.assertEqual(counter, 3)

    def test_final_origin(self):
        self.check_origin_change(False)

    def test_route_change_during_pending_stops_before_timeout(self):
        self.check_origin_change(True)

    def test_partial_writes_do_not_truncate_commands(self):
        browser = object.__new__(reader.Browser)
        browser.serial, browser.session, browser.outgoing = 0, None, 123
        data = bytearray()

        def part(fd, chunk):
            self.assertEqual(fd, 123)
            data.extend(chunk[:5])
            return len(chunk[:5])

        with patch.object(os, "write", side_effect=part):
            browser.send("Page.enable", {})
        self.assertEqual(data[-1], 0)
        self.assertEqual(json.loads(data[:-1]), {"id": 1, "method": "Page.enable", "params": {}})

    def test_pipe_error_does_not_skip_browser_shutdown(self):
        browser = object.__new__(reader.Browser)
        browser.pid, browser.outgoing, browser.answer = 123, 42, 43
        with patch.object(reader.signal, "setitimer"), patch.object(os, "close", side_effect=OSError), \
                patch.object(os, "kill") as terminate, patch.object(os, "waitpid", return_value=(123, 0)) as wait:
            browser.close()
        terminate.assert_called_once_with(123, reader.signal.SIGTERM)
        wait.assert_called_once_with(123, os.WNOHANG)

    def test_browser_is_headless_and_images_are_disabled(self):
        with patch.object(os, "posix_spawn", return_value=123) as spawn:
            browser = reader.Browser(reader.CHROMIUM, FANATICAL)
            os.close(browser.outgoing)
            os.close(browser.answer)
            binary, argv, _ = spawn.call_args.args
            self.assertEqual(binary, "/snap/bin/chromium")
            for flag in ("--headless", "--blink-settings=imagesEnabled=false",
                         "--remote-debugging-pipe", "--incognito"):
                self.assertIn(flag, argv)
            self.assertNotIn("--no-sandbox", argv)


def inspect(url, script):
    directory = Path.home() / "snap/chromium/common"
    directory.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=directory, prefix="scout-probe-") as home:
        env = {"HOME": home, "XDG_RUNTIME_DIR": home, "LANG": "C.UTF-8", "PATH": "/usr/bin:/bin"}
        budget = 22000 if url == FANATICAL else 90000 if url == EPIC else 15000
        started = time.monotonic()
        completed = subprocess.run(
            ["/usr/bin/python3", "-I", "-c", (HERE / "chromium-reader.py").read_text(), url, str(budget)],
            env=env, input=script, text=True, cwd=home, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            timeout=budget / 1000 + 3, check=False,
        )
        print(f"Chromium Snap {time.monotonic() - started:.2f} s")
        if completed.returncode:
            if completed.returncode == 81 and re.fullmatch(r"[45]\d{2}", completed.stdout.strip()):
                raise ValueError(f"HTTP {completed.stdout.strip()}")
            reason = {77: "HTTP 403", 78: "HTTP 429", 75: "timeout", 68: "connection failed",
                      79: "HTTP 403 Cloudflare challenge", 80: "HTTP 429 Cloudflare challenge"}
            raise ValueError(reason.get(completed.returncode, f"reader exit {completed.returncode}"))
        final_url, raw = completed.stdout.split("\n", 1)
        if not reader.allowed(final_url, url) or len(raw.encode()) > 65537:
            raise ValueError("unexpected page")
        data = json.loads(raw)
        if not isinstance(data, dict):
            raise ValueError("invalid result")
        return data


def epic_product(country):
    query = (RUNTIME / "epic_catalog/products.graphql").read_text(encoding="utf-8")
    script = (RUNTIME / "epic_catalog/reader.js").read_text(encoding="utf-8")
    inputs = {"country": country, "slugs": [EPIC_SLUG]}
    data = inspect(EPIC, script.replace("__QUERY__", json.dumps(query)).replace("__INPUT__", json.dumps(inputs)))
    if data.get("status") in ("failed", "challenge") and data.get("httpStatus") in (403, 429):
        raise ValueError(f"GraphQL {data['status']} HTTP {data['httpStatus']}")
    pages = data.get("mappings")
    if (data.get("status") != "loaded" or data.get("country") != country
            or not isinstance(pages, list) or len(pages) != 1
            or not isinstance(pages[0], dict) or pages[0].get("pageSlug") != EPIC_SLUG):
        raise ValueError("missing or mismatched product page")
    mapping = pages[0].get("mappings")
    offer = mapping.get("offer") if isinstance(mapping, dict) else None
    if not isinstance(offer, dict) or not offer.get("id") or offer["id"] != mapping.get("offerId"):
        raise ValueError("missing or mismatched product offer")
    for key in ("countriesBlacklist", "countriesWhitelist"):
        if key not in offer or not (offer[key] is None or isinstance(offer[key], list)):
            raise ValueError("missing country restrictions")
    # This is a reader check. The fixture product need not be free or even
    # available in the selected country when the live test runs.
    allowed = offer["countriesWhitelist"]
    if country in (offer["countriesBlacklist"] or []) or (allowed and country not in allowed):
        return "restricted"
    price = offer.get("price")
    total = price.get("totalPrice") if isinstance(price, dict) else None
    if not isinstance(total, dict) or not all(isinstance(total.get(key), int) for key in ("originalPrice", "discountPrice")):
        raise ValueError("missing offer price")
    return "priced"


def live(country):
    failures = []
    for order in ["Top Discount", "Price: Low to High"]:
        script = (RUNTIME / "fanatical_page/catalog.js").read_text().replace("__ORDER__", order)
        try:
            data = inspect(FANATICAL, script)
            games = data.get("games")
            if (data.get("status") != "loaded" or data.get("order") != order
                    or not isinstance(games, int) or games < 12):
                raise ValueError("incomplete catalogue")
            print("Fanatical", order, "OK", games, "games")
        except (ValueError, subprocess.TimeoutExpired) as error:
            failures.append(f"Fanatical {order}: {error}")
    try:
        info = inspect("https://www.fanatical.com/en/game/elden-ring-nightreign-deluxe-edition",
                       (RUNTIME / "fanatical_page/offer.js").read_text())
        if not (info.get("unrelated") or info.get("steam") and info.get("text")):
            raise ValueError("unrecognized product")
        print("Fanatical product OK")
    except (ValueError, subprocess.TimeoutExpired) as error:
        failures.append(f"Fanatical product: {error}")
    try:
        print("Epic", country, EPIC_SLUG, "OK", epic_product(country))
    except (ValueError, subprocess.TimeoutExpired) as error:
        failures.append(f"Epic {country}: {error}")
    if failures:
        raise SystemExit("\n".join(failures))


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
