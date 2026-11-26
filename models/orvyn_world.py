"""
The Orvyn Worlds model protocol, for adapters that put a world model (YUME, HY-WorldPlay…) behind
Orvyn Worlds. The server starts the adapter once per session, in the session's directory (the
start picture is there as start.png), with the GPU, and talks to it over stdin/stdout:

    in  (JSON lines)  {"type":"start","prompt":…,"image":"start.png"|null,"width":…,"height":…,"fps":…}
                      {"type":"keys","keys":["w","right"]}      whenever the held keys change
                      {"type":"stop"}
    out (binary)      frames: 4-byte big-endian length, then a JPEG; as fast as you make them

Logs go to stderr. Exit when told to stop (or when stdin closes).

    from orvyn_world import Session
    s = Session.open()                 # reads the start message
    model = load(s.prompt, s.image, s.width, s.height)
    while s.running:
        keys = s.keys()                # the keys held right now (a set)
        for frame in model.next_chunk(keys):   # e.g. a chunk of frames per action step
            s.send_rgb(frame)          # or s.send_jpeg(bytes)
"""

from __future__ import annotations

import io
import json
import struct
import sys
import threading
from pathlib import Path


class Session:
    def __init__(self, start: dict):
        self.prompt: str = start.get("prompt") or ""
        self.image: Path | None = Path(start["image"]) if start.get("image") else None
        self.width: int = int(start.get("width") or 640)
        self.height: int = int(start.get("height") or 360)
        self.fps: int = int(start.get("fps") or 24)
        self.running = True
        self._keys: set[str] = set()
        self._lock = threading.Lock()
        self._out = sys.stdout.buffer
        threading.Thread(target=self._read, daemon=True).start()

    @staticmethod
    def open() -> "Session":
        line = sys.stdin.readline()
        if not line:
            sys.exit(0)
        start = json.loads(line)
        if start.get("type") != "start":
            print("expected a start message", file=sys.stderr)
            sys.exit(1)
        return Session(start)

    def _read(self) -> None:
        for line in sys.stdin:
            try:
                m = json.loads(line)
            except json.JSONDecodeError:
                continue
            if m.get("type") == "keys":
                with self._lock:
                    self._keys = {str(k) for k in m.get("keys", [])}
            elif m.get("type") == "stop":
                break
        self.running = False

    def keys(self) -> set[str]:
        with self._lock:
            return set(self._keys)

    def action(self) -> tuple[float, float, float, float]:
        """The held keys as (forward, right, yaw, pitch), each -1..1: a common camera action."""
        k = self.keys()
        return (
            (1 if "w" in k else 0) - (1 if "s" in k else 0),
            (1 if "d" in k else 0) - (1 if "a" in k else 0),
            (1 if "right" in k else 0) - (1 if "left" in k else 0),
            (1 if "up" in k else 0) - (1 if "down" in k else 0),
        )

    def send_jpeg(self, data: bytes) -> None:
        try:
            self._out.write(struct.pack(">I", len(data)))
            self._out.write(data)
            self._out.flush()
        except BrokenPipeError:
            self.running = False

    def send_rgb(self, frame, quality: int = 80) -> None:
        """A frame as an HxWx3 uint8 array (numpy) or PIL image."""
        from PIL import Image  # the model's environment has Pillow

        img = frame if isinstance(frame, Image.Image) else Image.fromarray(frame)
        if img.size != (self.width, self.height):
            img = img.resize((self.width, self.height))
        buf = io.BytesIO()
        img.convert("RGB").save(buf, format="JPEG", quality=quality)
        self.send_jpeg(buf.getvalue())
