"""Python's http.client and urllib against `httpkit serve`. Usage: client.py BASE FIXTURE_DIR"""

import http.client
import pathlib
import sys
import urllib.error
import urllib.request
from urllib.parse import urlsplit

BASE = sys.argv[1]
ADDRESS = urlsplit(BASE)
FIXTURE = pathlib.Path(sys.argv[2])
INSIDE = b"inside-content-0123456789"
BIG = (bytes(range(251)) * (1024 * 1024 // 251 + 1))[: 1024 * 1024]
MODIFIED = "Thu, 02 Jan 2020 03:04:05 GMT"
ALLOW = "GET, HEAD, OPTIONS"
MARKER = b"OUTSIDE-THE-ROOT"
# No proxy from the environment or the registry.
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def connect():
    return http.client.HTTPConnection(ADDRESS.hostname, ADDRESS.port, timeout=60)


# http.client opens a new connection by itself after `Connection: close`.
shared = connect()


def call(path, method="GET", headers={}, body=None):
    shared.request(method, path, body, headers)
    response = shared.getresponse()
    content = response.read()
    check(MARKER not in content, "the marker came back for " + path)
    return response, content


def check(condition, what=""):
    if not condition:
        raise AssertionError(what)


def ok(name):
    print("ok", name, flush=True)


response, body = call("/inside.txt")
check((response.status, body) == (200, INSIDE))
check(response.headers["content-length"] == str(len(INSIDE)))
check(response.headers["accept-ranges"] == "bytes")
check(response.headers["last-modified"] == MODIFIED, response.headers["last-modified"])
check(response.headers["date"] is not None)
etag = response.headers["etag"]
check(etag.startswith('W/"'), etag)
ok("get")
response, body = call("/inside.txt", "HEAD")
check((response.status, body, response.headers["etag"]) == (200, b"", etag))
check(response.headers["content-length"] == str(len(INSIDE)))
ok("head")
response, body = call("/sub/nested.txt")
check((response.status, body) == (200, b"nested"))
ok("nested")
for path in ["/nosuch", "/", "/sub", "/sub/"]:
    response, body = call(path)
    check(response.status == 404 and response.headers["connection"] is None, path)
ok("not-found")
for path, expected in [("/a%20b.txt", b"spaced"), ("/empty", b""), ("/inside.txt?q=../..", INSIDE)]:
    response, body = call(path)
    check((response.status, body) == (200, expected), path)
ok("names")

for name, value, expected, content_range in [
    ("range", "bytes=7-13", INSIDE[7:14], "bytes 7-13/25"),
    ("suffix", "bytes=-5", INSIDE[-5:], "bytes 20-24/25"),
    ("open-range", "bytes=20-", INSIDE[20:], "bytes 20-24/25"),
]:
    response, body = call("/inside.txt", headers={"Range": value})
    check((response.status, body) == (206, expected), (name, response.status))
    check(response.headers["content-range"] == content_range)
    ok(name)
response, body = call("/inside.txt", headers={"Range": "bytes=0-1,3-4"})
check((response.status, body) == (200, INSIDE))
ok("multi-range")
response, body = call("/big.bin", headers={"Range": "bytes=0-99999"})
response, rest = call("/big.bin", headers={"Range": "bytes=%d-" % len(body)})
check(response.status == 206 and body + rest == BIG)
ok("resume")
for value in ["bytes=25-", "bytes=1000-2000", "bytes=-0"]:
    response, body = call("/inside.txt", headers={"Range": value})
    check(response.status == 416 and response.headers["content-range"] == "bytes */25", value)
ok("unsatisfiable")

for method in ["GET", "HEAD"]:
    response, body = call("/inside.txt", method, {"If-None-Match": etag})
    check((response.status, body, response.headers["etag"]) == (304, b"", etag))
response, body = call("/inside.txt", headers={"If-None-Match": '"other"'})
check((response.status, body) == (200, INSIDE))
ok("if-none-match")
response, body = call("/inside.txt", headers={"If-Modified-Since": MODIFIED})
check((response.status, body) == (304, b""))
try:
    OPENER.open(urllib.request.Request(BASE + "/inside.txt", headers={"If-Modified-Since": MODIFIED}))
except urllib.error.HTTPError as error:
    check(error.code == 304)
else:
    check(False, "urllib got no 304")
response, body = call("/inside.txt", headers={"If-Modified-Since": "Wed, 01 Jan 2020 00:00:00 GMT"})
check((response.status, body) == (200, INSIDE))
ok("if-modified-since")
# The validators are weak, so `If-Range` never holds and the whole file comes (RFC 9110 13.1.5).
for validator in [etag, MODIFIED]:
    response, body = call("/inside.txt", headers={"Range": "bytes=7-", "If-Range": validator})
    check((response.status, body) == (200, INSIDE), validator)
ok("if-range")
for headers in [{"If-Match": etag}, {"If-Unmodified-Since": "Wed, 01 Jan 2020 00:00:00 GMT"}]:
    response, body = call("/inside.txt", headers=headers)
    check(response.status == 412, headers)
ok("preconditions")

for target in ["*", "/inside.txt", "/nosuch"]:
    response, body = call(target, "OPTIONS")
    check((response.status, body, response.headers["allow"]) == (200, b"", ALLOW), target)
ok("options")
for method, status in [("POST", 405), ("PUT", 405), ("DELETE", 405), ("PATCH", 405), ("PROPFIND", 501)]:
    response, body = call("/inside.txt", method)
    check(response.status == status and response.headers["connection"] == "close", method)
    check(status != 405 or response.headers["allow"] == ALLOW, method)
response, body = call("/inside.txt", "POST", body=b"x" * 100)
check(response.status == 405)
ok("methods")

for line in (FIXTURE / "hostile.txt").read_text().splitlines():
    status, path = line.split(" ", 1)
    response, body = call(path)
    check(response.status == int(status), (path, response.status))
ok("hostile")
with OPENER.open(BASE + "/inside.txt", timeout=60) as answer:
    check(answer.read() == INSIDE)
ok("still-serving")
