"""Check the running field-layout example via MCP. Requires Pillow."""
import base64
import json
import os
import io
import time
import urllib.request
from PIL import Image

url = os.getenv("MCP_URL", "http://127.0.0.1:15871/mcp")
headers = {"Accept": "application/json, text/event-stream", "Content-Type": "application/json",
           "Authorization": "Bearer " + os.environ["BEVY_MCP_HARNESS_TOKEN"]}


def rpc(method, params):
    body = dict(jsonrpc="2.0", method=method, params=params)
    if not method.startswith("notifications/"):
        body["id"] = time.time_ns() // 1000000
    with urllib.request.urlopen(urllib.request.Request(url, json.dumps(body).encode(), headers), timeout=30) as r:
        if sid := r.headers.get("Mcp-Session-Id"):
            headers["Mcp-Session-Id"] = sid
        if "id" not in body:
            return
        if r.headers.get_content_type() == "application/json":
            reply = json.load(r)
        else:
            reply = next(json.loads(line[5:]) for line in r if line.startswith(b"data:") and line[5:].strip())
        if "error" in reply:
            raise RuntimeError(reply["error"])
        return reply["result"]


rpc("initialize", dict(protocolVersion="2025-06-18", capabilities={}, clientInfo=dict(name="field-layout", version="1")))
rpc("notifications/initialized", {})


def call(name, **args):
    response = rpc("tools/call", dict(name=name, arguments=args))
    if response.get("isError"):
        raise RuntimeError(response["content"])
    return response["content"]


def field_width():
    # Measure rendered ink, since a populated editor can still display no text.
    x, y, w, _ = button
    blocks = call("screenshot", crop=[x, y - 72, w, 72])
    if not blocks:  # Harness 0.4 suppresses identical consecutive frames.
        return None
    data = next(b["data"] for b in blocks if b["type"] == "image")
    image = Image.open(io.BytesIO(base64.b64decode(data))).convert("RGB")
    # Only the input uses this dark blue foreground.
    ink = [x for y in range(image.height) for x in range(image.width)
           if image.getpixel((x, y)) == (22, 54, 74)]
    assert ink, "input has no visible text"
    return max(ink) - min(ink)


tree = json.loads(call("ui_tree", refresh=True)[0]["text"])
sizes = {n["text"]: n["rect"][2:] for n in tree["nodes"] if "text" in n}
print(sizes)
# Accept a future Bevy fix as long as markup matches native layout.
assert sizes["Markup flex label"] == sizes["Native flex label"]
for label in ["Grow only label", "Intrinsic label", "Minimum height label"]:
    assert sizes[label][1] > 0, label

button = next(n["rect"] for n in tree["nodes"] if n.get("text") == "Replace value")
widths = []
for _ in range(4):
    call("click_node", text_contains="Replace value")
    time.sleep(.25)
    widths.append(field_width())
# A cached first frame may be omitted. The next three must all differ
# from their predecessors and the fourth restores the starting value.
a, b, c = widths[1:]
assert None not in (a, b, c) and a == c and a != b, widths
print("Input ink widths", widths)
