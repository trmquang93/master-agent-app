#!/usr/bin/env python3
"""A local stand-in for the Messages API, so the real claude runs with no login and no network: every turn answers "ok".
What each request's last user message said is appended to the file named by the first argument. Prints its port."""
import json
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class H(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, body, kind="application/json"):
        self.send_response(200)
        self.send_header("content-type", kind)
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.reply(b"{}")

    def do_HEAD(self):
        self.reply(b"")

    def do_POST(self):
        req = json.loads(self.rfile.read(int(self.headers.get("content-length", 0))) or b"{}")
        if "count_tokens" in self.path:
            return self.reply(b'{"input_tokens": 1}')
        said = [m["content"] for m in req.get("messages", []) if m.get("role") == "user"]
        if said:
            last = said[-1]
            texts = [last] if isinstance(last, str) else [b.get("text", "") for b in last if b.get("type") == "text"]
            with open(sys.argv[1], "a") as f:
                f.write(json.dumps([t for t in texts if not t.startswith("<system-reminder>")]) + "\n")
        msg = {"id": "msg_1", "type": "message", "role": "assistant", "model": req.get("model", "mock"), "content": [], "stop_reason": None,
               "stop_sequence": None, "usage": {"input_tokens": 1, "output_tokens": 1}}
        if not req.get("stream"):
            msg.update(content=[{"type": "text", "text": "ok"}], stop_reason="end_turn")
            return self.reply(json.dumps(msg).encode())
        events = [("message_start", {"message": msg}),
                  ("content_block_start", {"index": 0, "content_block": {"type": "text", "text": ""}}),
                  ("content_block_delta", {"index": 0, "delta": {"type": "text_delta", "text": "ok"}}),
                  ("content_block_stop", {"index": 0}),
                  ("message_delta", {"delta": {"stop_reason": "end_turn", "stop_sequence": None}, "usage": {"output_tokens": 1}}),
                  ("message_stop", {})]
        self.reply("".join("event: %s\ndata: %s\n\n" % (n, json.dumps(dict(d, type=n))) for n, d in events).encode(), "text/event-stream")


s = ThreadingHTTPServer(("127.0.0.1", 0), H)
print(s.server_address[1], flush=True)
s.serve_forever()
