"""Python's http.client and urllib against httpkit's server. Usage: client.py http://127.0.0.1:PORT"""

import http.client
import sys
import urllib.error
import urllib.request
from urllib.parse import urlsplit

BASE = sys.argv[1]
ADDRESS = urlsplit(BASE)
BIG = 8 * 1024 * 1024
PARTS = b"".join(b"part%d;" % n for n in range(10))
# No proxy from the environment or the registry.
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def pattern(length):
    return (bytes(range(251)) * (length // 251 + 1))[:length]


def connect():
    return http.client.HTTPConnection(ADDRESS.hostname, ADDRESS.port, timeout=30)


def call(connection, method, path, body=None, headers={}, **options):
    connection.request(method, path, body, headers, **options)
    response = connection.getresponse()
    return response, response.read()


def check(condition, what=""):
    if not condition:
        raise AssertionError(what)


def ok(name):
    print("ok", name, flush=True)


shared = connect()
response, body = call(shared, "GET", "/hello")
check((response.status, body) == (200, b"hello"))
first = response.headers["x-conn"]
ok("hello")


def again(method, path, body=None, headers={}, **options):
    response, content = call(shared, method, path, body, headers, **options)
    check(response.headers["x-conn"] == first, "a new connection for " + path)
    return response, content


response, body = again("HEAD", "/hello")
check((response.status, response.headers["content-length"], body) == (200, "5", b""))
ok("head")
response, body = again("GET", "/hello")
check(body == b"hello")
ok("reuse")
response, body = again("GET", "/chunked")
check(response.headers["transfer-encoding"] == "chunked" and body == PARTS)
ok("chunked")
response, body = again("GET", "/big")
check(body == pattern(BIG), len(body))
ok("big")
response, body = again("GET", "/bigchunked")
check(body == pattern(BIG), len(body))
ok("bigchunked")
upload = pattern(4 * 1024 * 1024)
response, body = again("POST", "/echo", upload)
check(body == upload, len(body))
ok("upload")
pieces = (upload[at : at + 10000] for at in range(0, len(upload), 10000))
response, body = again("POST", "/echo", pieces, encode_chunked=True)
check(response.headers["x-chunked"] == "1" and body == upload, len(body))
ok("chunked-upload")
# http.client does not wait for the 100, and skips it when it comes.
response, body = again("POST", "/echo", b"abc", {"Expect": "100-continue"})
check((response.status, response.headers["x-expect"], body) == (200, "1", b"abc"))
ok("expect")

for path, data, expected in [
    ("/r302", None, b"hello"),
    ("/r302", b"gone", b"hello"),
    ("/r303", b"gone", b"hello"),
    ("/r307", None, b""),
]:
    with OPENER.open(BASE + path, data, timeout=30) as answer:
        check(answer.read() == expected, path)
# urllib will not repeat a POST on 307: that the refusal is its own is what is checked.
try:
    OPENER.open(BASE + "/r307", b"kept", timeout=30)
except urllib.error.HTTPError as error:
    check(error.code == 307)
else:
    check(False, "urllib repeated a POST")
ok("redirects")

for path, status in [("/status204", 204), ("/status304", 304), ("/nosuch", 404)]:
    response, body = again("GET", path)
    check(response.status == status, (path, response.status))
ok("status")

connection = connect()
response, body = call(connection, "POST", "/deny", b"x" * 1000, {"Expect": "100-continue"})
check((response.status, body) == (403, b"denied\n"), response.status)
ok("refuse-deny")
connection = connect()
connection.putrequest("POST", "/echo")
connection.putheader("Content-Length", str(BIG + 1))
connection.endheaders()
response = connection.getresponse()
check(response.status == 413 and response.headers["connection"] == "close", response.status)
ok("refuse-413")
response, body = call(connect(), "GET", "/hello", None, {"Expect": "200-ok"})
check(response.status == 417, response.status)
ok("refuse-417")
