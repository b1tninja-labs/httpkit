"""Python's http.server for httpkit's client. Prints the port; ends when stdin does.

http.server parses requests and writes heads. It has no chunked writer, so the chunked routes are
framed here.
"""

import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

BIG = 8 * 1024 * 1024


def pattern(length):
    return (bytes(range(251)) * (length // 251 + 1))[:length]


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 30

    def log_message(self, *args):
        pass

    def handle(self):
        try:
            super().handle()
        except OSError:
            pass  # The client refuses some answers and leaves.

    def handle_expect_100(self):
        if self.path == "/deny":
            return True
        return super().handle_expect_100()

    def head(self, status, fields=()):
        self.send_response(status)
        self.send_header("X-Peer-Port", str(self.client_address[1]))
        for name, value in fields:
            self.send_header(name, value)
        self.end_headers()

    def reply(self, status, body=b"", fields=()):
        self.head(status, [*fields, ("Content-Length", str(len(body)))])
        if self.command != "HEAD":
            self.wfile.write(body)

    def chunked(self, pieces, trailers=b"", coding="chunked", pause=0.0):
        self.head(200, [("Transfer-Encoding", coding)])
        for piece in pieces:
            self.wfile.write(b"%x\r\n%s\r\n" % (len(piece), piece))
            time.sleep(pause)
        self.wfile.write(b"0\r\n" + trailers + b"\r\n")

    def do_GET(self):
        path = self.path
        if path == "/hello":
            self.reply(200, b"hello")
        elif path == "/chunked":
            self.chunked(b"part%d;" % n for n in range(10))
        elif path == "/trailers":
            self.chunked([b"trailed"], b"X-Checksum: 1\r\n")
        elif path == "/big":
            self.reply(200, pattern(BIG))
        elif path == "/bigchunked":
            whole = pattern(BIG)
            self.chunked(whole[at : at + 16384] for at in range(0, BIG, 16384))
        elif path == "/drip":
            self.chunked((b"." for _ in range(100)), pause=0.05)
        elif path == "/untilclose":
            self.head(200, [("Connection", "close")])
            self.wfile.write(b"until close")
        elif path == "/coded":
            self.chunked([b"x"], coding="gzip, chunked")
        elif path == "/many":
            self.reply(200, fields=[("X-Many", str(n)) for n in range(100)])
        elif path == "/loop":
            self.reply(302, fields=[("Location", "/loop")])
        elif path == "/r302":
            self.reply(302, fields=[("Location", "/hello")])
        elif path == "/status204":
            self.head(204)
        elif path == "/status304":
            self.head(304, [("ETag", '"x"')])
        elif path == "/close":
            self.reply(200, b"bye", [("Connection", "close")])
        else:
            self.reply(404, b"no\n")

    do_HEAD = do_GET

    def do_POST(self):
        if self.path == "/deny":
            self.close_connection = True
            self.reply(403, b"denied\n", [("Connection", "close")])
            return
        body = self.rfile.read(int(self.headers.get("content-length", 0)))
        if self.path == "/r303":
            self.reply(303, fields=[("Location", "/hello")])
        elif self.path in ("/r307", "/r308"):
            self.reply(int(self.path[2:]), fields=[("Location", "/echo")])
        else:
            self.reply(200, body)


def end_with_stdin():
    sys.stdin.read()
    os._exit(0)


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=end_with_stdin, daemon=True).start()
print(server.server_address[1], flush=True)
server.serve_forever()
