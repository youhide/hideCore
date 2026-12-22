"""An API that has something to log."""

import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Api(BaseHTTPRequestHandler):
    def do_GET(self):
        began = time.perf_counter()
        body = json.dumps({"path": self.path, "total": sum(range(200_000))}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
        took = (time.perf_counter() - began) * 1000
        print(f"GET {self.path} 200 {took:.1f} ms")

    def log_message(self, *_):
        pass


print("shop-api: connected to db, cache")
print("shop-api: listening on :8000")
ThreadingHTTPServer(("", 8000), Api).serve_forever()
