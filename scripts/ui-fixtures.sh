#!/usr/bin/env bash
#
# Start a throwaway RelayCore instance with traffic worth looking at, then screenshot the UI.
#
# The point is to review the interface against data that exercises it: non-ASCII text (this project's
# users read Chinese), errors, redirects, binary and large bodies, every common method, a WebSocket,
# and a gRPC-shaped exchange. A UI inspected only against a couple of 200s hides most of its bugs.
#
# Usage: ./scripts/ui-fixtures.sh [out-dir]
#
# Everything runs on loopback on ports 18080-18099, and the instance is killed on exit.
# Set CDP_PORT if 9222 is already taken: it usually is, because Chrome is a single-instance app on
# macOS and a developer's own browser happily answers on that port — which is how a harness ends up
# screenshotting someone else's tabs.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-/tmp/relay-core-ui}"
CDP_PORT="${CDP_PORT:-9222}"
export CDP_PORT
PROXY_PORT=18080
API_PORT=18082
UPSTREAM_PORT=18090
GRPC_PORT=18091
# Deliberately nothing listens here: a request through the proxy to a dead port is how the fixtures
# produce an upstream error, which is a different rendering from an HTTP error status.
DEAD_PORT=18099
WORKDIR="$(mktemp -d)"
PIDS=()

cleanup() {
  for pid in "${PIDS[@]:-}"; do kill "$pid" 2>/dev/null || true; done
  pkill -f "remote-debugging-port=$CDP_PORT" 2>/dev/null || true
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

echo "==> building the Web UI, then the CLI that embeds it"
# Order matters and skipping this is how the harness lies: the CLI serves assets copied from the
# build, so without this step it screenshots the previous UI and reports findings about code that is
# not running.
"$ROOT/scripts/webui-build.sh" >/dev/null
cargo build -p relay-core-cli --manifest-path "$ROOT/Cargo.toml" >/dev/null

BIN="$(cargo metadata --manifest-path "$ROOT/Cargo.toml" --format-version 1 --no-deps \
  | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["target_directory"])')/debug/relay-core-cli"
[ -x "$BIN" ] || { echo "no CLI at $BIN" >&2; exit 1; }

echo "==> starting an upstream with text, errors, redirects and binary bodies"
python3 - "$UPSTREAM_PORT" <<'PY' &
import gzip, json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
BIG = ("x" * 4096 + "\n") * 64


def png_bytes() -> bytes:
    """A small gradient PNG, built here so the fixture needs no image library."""
    import struct, zlib

    width = height = 96
    raw = b""
    for y in range(height):
        raw += b"\x00" + bytes(
            component
            for x in range(width)
            for component in (x * 255 // width, y * 255 // height, 128)
        )

    def chunk(kind: bytes, data: bytes) -> bytes:
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)
        )

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )

class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def _send(self, status, body: bytes, ctype="application/json; charset=utf-8", extra=None):
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/hello":
            self._send(200, json.dumps(
                {"message": "你好，世界", "status": "ok", "emoji": "🚦", "nested": {"键": "值"}},
                ensure_ascii=False).encode())
        elif path == "/big":
            self._send(200, BIG.encode(), "text/plain; charset=utf-8")
        elif path == "/png":
            self._send(200, png_bytes(), "image/png")
        elif path == "/binary":
            self._send(200, bytes(range(256)) * 8, "application/octet-stream")
        elif path == "/msgpack":
            # MessagePack: {"ok": true, "v": 42}
            self._send(200, bytes([0x82, 0xa2, 0x6f, 0x6b, 0xc3, 0xa1, 0x76, 42]), "application/msgpack")
        elif path == "/gz":
            body = gzip.compress(("压缩内容：" + BIG[:200]).encode())
            self._send(200, body, "text/plain; charset=utf-8", {"Content-Encoding": "gzip"})
        elif path == "/redirect":
            self._send(302, b"", "text/plain", {"Location": f"http://127.0.0.1:{PORT}/hello"})
        elif path == "/notfound":
            self._send(404, json.dumps({"error": "未找到该资源"}, ensure_ascii=False).encode())
        elif path == "/boom":
            self._send(500, json.dumps({"error": "internal", "detail": "失败原因"}).encode())
        elif path == "/events":
            # A real `text/event-stream`: the engine parses it *as it streams*, which is the only way
            # the Messages panel can have anything to draw. Flushed per event on purpose — an event
            # held until the end of the response would still be parsed, but it would not exercise the
            # streaming path that makes events visible while a long-lived stream is still open.
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.end_headers()
            for i in range(3):
                self.wfile.write(f"event: tick\ndata: 第 {i} 条\n\n".encode())
                self.wfile.flush()
            self.wfile.write(b"data: unnamed event\n\n")
            self.wfile.flush()
        elif path == "/slow":
            import time; time.sleep(2)
            self._send(200, b'{"slow":true}')
        else:
            self._send(200, json.dumps({"path": path}, ensure_ascii=False).encode())

    def do_POST(self):
        path = self.path.split("?")[0]
        length = int(self.headers.get("Content-Length") or 0)
        self.rfile.read(length)
        if path == "/graphql":
            self._send(
                200,
                json.dumps(
                    {"data": {"user": {"id": "42", "name": "Ada"}}, "errors": [{"message": "deprecation warning"}]},
                    ensure_ascii=False,
                ).encode(),
            )
            return
        self._send(201, json.dumps({"created": True, "你好": "世界"}, ensure_ascii=False).encode())

    def do_PUT(self): self.do_POST()
    def do_PATCH(self): self.do_POST()
    def do_DELETE(self): self._send(204, b"")
    def do_HEAD(self): self._send(200, b"")

    def log_message(self, *args): pass


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
PY
PIDS+=($!)

echo "==> starting an h2c upstream that answers like gRPC"
python3 - "$GRPC_PORT" <<'PY' &
import socket, struct, sys, threading

PORT = int(sys.argv[1])
# Enough of HTTP/2 to answer a preface and one request with a gRPC-shaped response, so the capture has
# a real h2c flow with trailers to render.
PREFACE = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
H2_HEADERS = b"\x00\x00\x00\x04\x00\x00\x00\x00\x00"      # SETTINGS
H2_ACK = b"\x00\x00\x00\x04\x01\x00\x00\x00\x00"           # SETTINGS ack


def frame(kind, flags, stream, payload=b""):
    return struct.pack(">I", len(payload))[1:] + bytes([kind, flags]) + struct.pack(">I", stream) + payload


def serve(conn):
    try:
        conn.recv(24)
        conn.sendall(H2_ACK)
        while True:
            data = conn.recv(65535)
            if not data:
                return
            if data[3:4] == b"\x01":  # HEADERS
                conn.sendall(H2_ACK)
                body = b"\x00\x00\x00\x00\x05hello"        # one 5-byte gRPC message
                headers = (b"\x88" + b"\x0f\x10" + b"\x0f\x0d" + b"\x0f\x0d\x09"
                           + b"\x0f\x0d\x0b\x61\x70\x70\x6c\x69\x63\x61\x74\x69\x6f\x6e"
                           b"\x2f\x67\x72\x70\x63")
                conn.sendall(frame(0x01, 0x04, 1, headers))
                conn.sendall(frame(0x00, 0x00, 1, body))
                trailers = b"\x0f\x0b\x67\x72\x70\x63\x2d\x73\x74\x61\x74\x75\x73\x01\x30"
                conn.sendall(frame(0x01, 0x05, 1, trailers))
    except OSError:
        pass
    finally:
        conn.close()


server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", PORT))
server.listen(16)
while True:
    conn, _ = server.accept()
    threading.Thread(target=serve, args=(conn,), daemon=True).start()
PY
PIDS+=($!)

sleep 2

echo "==> starting relay-core with the Web UI"
# `RELAY_DATA_DIR` keeps this instance out of the way of a daemon the developer already has running:
# without it the second daemon refuses to start ("another daemon already owns <dir>"), and the
# harness then blames the UI for an instance that never came up.
RELAY_DATA_DIR="$WORKDIR/data" \
  "$BIN" run --listen "127.0.0.1:$PROXY_PORT" --api-port "$API_PORT" --web \
  > "$WORKDIR/proxy.log" 2>&1 &
PIDS+=($!)

# The control API wants a bearer token, and the daemon prints the Web UI URL carrying it. Poll with
# it: an unauthenticated `curl -sf` gets 401, so the old readiness loop silently burned its whole
# timeout and the run continued against an instance that might not have been up.
TOKEN=""
for _ in $(seq 1 40); do
  TOKEN="$(grep -o '#token=[a-f0-9]*' "$WORKDIR/proxy.log" 2>/dev/null | head -1 | cut -d= -f2 || true)"
  if [ -n "$TOKEN" ] && curl -sf -o /dev/null -H "Authorization: Bearer $TOKEN" \
      "http://127.0.0.1:$API_PORT/api/v1/flows"; then
    break
  fi
  sleep 0.5
done
[ -n "$TOKEN" ] || { echo "the daemon never printed a UI token; see $WORKDIR/proxy.log" >&2; exit 1; }

echo "==> driving traffic through the proxy"
PROXY="http://127.0.0.1:$PROXY_PORT"
U="http://127.0.0.1:$UPSTREAM_PORT"
fetch() { curl -s -o /dev/null -x "$PROXY" --max-time 12 "$1" || true; }

fetch "$U/hello"
fetch "$U/hello?token=secret-value&q=中文"
fetch "$U/big"
fetch "$U/events"
fetch "$U/gz"
fetch "$U/png"
fetch "$U/binary"
fetch "$U/msgpack"
fetch "$U/notfound"
fetch "$U/boom"
fetch "$U/redirect"
fetch "$U/slow"
curl -s -o /dev/null -x "$PROXY" -X POST -H 'Content-Type: application/json' \
  --data '{"operationName":"GetUser","query":"query GetUser($id: ID!) { user(id: $id) { id name } }","variables":{"id":"42"}}' \
  "$U/graphql" || true
curl -s -o /dev/null -x "$PROXY" -X POST -H 'Content-Type: application/json' \
  --data '{"name":"测试","value":42}' "$U/create" || true
curl -s -o /dev/null -x "$PROXY" -X PUT --data '更新' "$U/update" || true
curl -s -o /dev/null -x "$PROXY" -X DELETE "$U/delete" || true
curl -s -o /dev/null -x "$PROXY" -I "$U/hello" || true
# A gRPC-shaped call to the h2c upstream: h2c through the proxy, which is the path most likely to
# render oddly because the framing is binary.
curl -s -o /dev/null -x "$PROXY" --http2-prior-knowledge --max-time 12 \
  -H 'content-type: application/grpc+proto' -H 'te: trailers' \
  --data-binary $'\x00\x00\x00\x00\x03req' "http://127.0.0.1:$GRPC_PORT/pkg.Service/Method" || true
# Real TLS traffic, so the detail view has a certificate-backed flow too.
fetch "https://example.com/"

# Install one temporary rule transaction so RulesView (Temporary Rules panel) and TraceView
# (Simulate active rules dry-run diff) both have live state to render in the screenshots.
curl -sf -o /dev/null -X POST \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  --data '{"ttl_secs":600,"note":"ui-fixture temp rule","rules":[{"id":"fixture-temp-hdr","name":"Add Fixture Header","active":true,"stage":"ResponseHeaders","priority":50,"termination":"Continue","filter":{"type":"All"},"actions":[{"type":"AddResponseHeader","config":{"name":"X-Fixture-Rule","value":"active"}}],"constraints":null}]}' \
  "http://127.0.0.1:$API_PORT/api/v1/rules/transactions" || true

sleep 1
COUNT=$(curl -s -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:$API_PORT/api/v1/flows?limit=100" \
  | python3 -c 'import json,sys; print(len(json.load(sys.stdin).get("items", [])))')
echo "==> $COUNT flows captured"
# A harness that cannot count its own traffic reports "0 flows captured" and lets every later finding
# be read against an empty UI, so fail loudly instead.
[ "$COUNT" -gt 0 ] || { echo "no flows were captured; the fixture traffic never reached the proxy" >&2; exit 1; }

echo "==> starting headless Chrome with a debugging port"
rm -rf "$WORKDIR/chrome"
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
  --headless --disable-gpu --no-sandbox --hide-scrollbars \
  --remote-debugging-port="$CDP_PORT" --user-data-dir="$WORKDIR/chrome" \
  --window-size=1600,1000 about:blank > "$WORKDIR/chrome.log" 2>&1 &
PIDS+=($!)

echo "==> keeping traffic arriving while the UI is open"
# Without this the screenshot session is a *frozen* list: every row was loaded from `/api/v1/flows`,
# so nothing exercises the path where the browser summarises a capture that just arrived over SSE.
# Those two derivations disagree (that is the "the path changes when I refresh" report), and both must
# be on screen at the same time for `ui-snapshot.mjs` to compare them. Slow enough to stay readable.
(
  for i in $(seq 1 200); do
    curl -s -o /dev/null -x "$PROXY" --max-time 5 "$U/tick-$i?marker=$i" || true
    # Vary the shape as well: a POST, a 404, and a target with nothing listening (an upstream error,
    # which is a whole different rendering — no status, an error badge, an error in the detail pane).
    # Comparing only successful GETs would leave those rows unchecked.
    case $((i % 3)) in
      0) curl -s -o /dev/null -x "$PROXY" --max-time 5 -X POST --data '{"tick":true}' "$U/tick-post" || true ;;
      1) curl -s -o /dev/null -x "$PROXY" --max-time 5 "$U/notfound?tick=$i" || true ;;
      2) curl -s -o /dev/null -x "$PROXY" --max-time 5 "http://127.0.0.1:$DEAD_PORT/dead-$i" || true ;;
    esac
    sleep 0.7
  done
) &
PIDS+=($!)

# Open the URL the daemon printed, token fragment and all. The UI trades that fragment for the
# `relay_core_token` cookie; `/` without it authenticates nothing, so the browser gets 401s, the flow
# list renders empty, and the harness then reports on a blank UI.
node "$ROOT/scripts/ui-snapshot.mjs" "http://127.0.0.1:$API_PORT/#token=$TOKEN" "$OUT" "${@:2}"
echo "==> screenshots in $OUT"
