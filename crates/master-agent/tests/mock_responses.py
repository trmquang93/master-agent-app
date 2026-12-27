#!/usr/bin/env python3
"""A local stand-in for the model API Codex talks to (Responses, over SSE), so the real Codex CLI runs with no account and no network.
argv: <log>. Prints the port it listens on. Each turn: waits MOCK_DELAY seconds, then answers "OK done". The log gets what the user
said, one JSON line a turn: the text parts and how many images."""
import json
import os
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Mock(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.end_headers()
        self.wfile.write(b'{"object":"list","data":[],"models":[]}')

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])) or b"{}")
        said = [i for i in body.get("input", []) if i.get("role") == "user"]
        # (the title Codex asks for a new task is a request of its own, not something the person said)
        if said and not str(said[-1]["content"][0].get("text", "")).startswith("Generate a concise"):
            parts = said[-1]["content"]
            with open(sys.argv[1], "a", encoding="utf-8") as f:
                f.write(json.dumps({"text": "".join(p.get("text", "") for p in parts), "images": sum(p.get("type") == "input_image" for p in parts)}, ensure_ascii=False) + "\n")
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()

        def ev(kind, **more):
            self.wfile.write(("event: %s\ndata: %s\n\n" % (kind, json.dumps(dict(type=kind, **more)))).encode())
            self.wfile.flush()

        ev("response.created", response={"id": "r1"})
        time.sleep(float(os.environ.get("MOCK_DELAY", "1.5")))
        ev("response.output_item.done", item={"type": "message", "role": "assistant", "id": "m1", "content": [{"type": "output_text", "text": "OK done"}]})
        usage = {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2, "input_tokens_details": None, "output_tokens_details": None}
        ev("response.completed", response={"id": "r1", "usage": usage})


server = ThreadingHTTPServer(("127.0.0.1", 0), Mock)
print(server.server_address[1], flush=True)
server.serve_forever()
