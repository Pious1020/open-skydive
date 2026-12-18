"""Caramel-2 text-to-speech as a local HTTP service for Open Skydive.

The model loads once and stays in memory. Two endpoints:

  POST /v1/audio/speech   OpenAI-compatible: {"input", "voice", "response_format"} -> a whole
                          file (wav, or mp3 through ffmpeg). Used for spoken replies outside
                          live calls ([voice] tts_engine = "api").
  POST /v1/audio/stream   {"input", "voice"} -> raw PCM16 mono at 48 kHz, chunked as it is
                          made, so playback starts after about 0.2 s. Used by live calls.

MLX streams belong to the thread that made them, so the model lives on one worker thread and
every request runs there in turn; HTTP threads only queue jobs and pass audio along.

Run with Caramel's own environment:
  ~/Developer/caramel-2/.venv/bin/python caramel_tts.py [--port 18090] [--caramel ~/Developer/caramel-2]
"""

import argparse
import json
import logging
import queue
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import numpy as np

log = logging.getLogger("caramel_tts")
ENGINE = None
JOBS = queue.Queue()  # callables run on the model thread
VOICES = ("caramel-2-female", "caramel-2-male")
MAX_INPUT = 4000  # characters of text per request
MAX_BODY = 64 * 1024
RATE = 48000


def on_model_thread(fn):
    """Run fn on the model thread and return its result (or raise its error)."""
    done = queue.Queue()

    def job():
        try:
            done.put((True, fn()))
        except Exception as e:  # noqa: BLE001 (handed back to the caller)
            done.put((False, e))

    JOBS.put(job)
    ok, value = done.get()
    if not ok:
        raise value
    return value


def model_thread(caramel_dir, ready):
    global ENGINE
    sys.path.insert(0, caramel_dir)
    from caramel import CaramelEngine  # noqa: E402 (path set above)

    t0 = time.time()
    ENGINE = CaramelEngine(Path(caramel_dir) / "weights")
    for _ in ENGINE.stream("Ready.", VOICES[0]):  # warm up the kernels
        pass
    log.info("caramel-2 loaded in %.1fs", time.time() - t0)
    ready.set()
    while True:
        JOBS.get()()


def pick_voice(v):
    return v if v in VOICES else VOICES[0]


# Streamed audio skips Caramel's loudness mastering and comes out about 11 dB quieter
# (RMS 0.043 on a test line); a fixed gain brings it near the mastered level.
STREAM_GAIN = 1.8


def to_pcm16(audio):
    a = np.asarray(audio, dtype=np.float32).reshape(-1) * STREAM_GAIN
    return (np.clip(a, -1.0, 1.0) * 32767.0).astype("<i2").tobytes()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, format, *args):  # noqa: A002 (base class name)
        log.debug(format, *args)

    def body(self):
        n = int(self.headers.get("Content-Length", "0"))
        return json.loads(self.rfile.read(n) or b"{}")

    def fail(self, code, msg):
        data = json.dumps({"error": {"message": msg}}).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path.rstrip("/") in ("/health", "/v1/health"):
            data = b'{"status":"ok"}'
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        else:
            self.fail(404, "not found")

    def do_POST(self):
        # a web page in a local browser could otherwise make the laptop talk (or keep the GPU busy)
        if self.headers.get("Origin") is not None:
            return self.fail(403, "browser requests are refused")
        path = self.path.rstrip("/")
        if int(self.headers.get("Content-Length", "0")) > MAX_BODY:
            return self.fail(413, "request too large")
        try:
            b = self.body()
        except (ValueError, json.JSONDecodeError):
            return self.fail(400, "bad JSON")
        text = (b.get("input") or "").strip()
        if not text:
            return self.fail(400, "no input text")
        if len(text) > MAX_INPUT:
            return self.fail(400, f"input longer than {MAX_INPUT} characters")
        voice = pick_voice(b.get("voice"))
        if path == "/v1/audio/speech":
            return self.speech(text, voice, (b.get("response_format") or "wav").lower(), b)
        if path == "/v1/audio/stream":
            return self.stream(text, voice)
        return self.fail(404, "not found")

    def speech(self, text, voice, fmt, b):
        t0 = time.time()
        with tempfile.TemporaryDirectory() as d:
            out = Path(d) / "speech.wav"
            try:
                on_model_thread(lambda: ENGINE.generate(text, voice=voice, style=b.get("style", "normal"),
                                                        output=out, best_of=min(max(int(b.get("best_of", 1)), 1), 4)))
            except Exception as e:  # noqa: BLE001 (reported to the client)
                log.exception("speech failed")
                return self.fail(500, str(e))
            if fmt == "mp3":
                mp3 = Path(d) / "speech.mp3"
                subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", "-i", str(out),
                                "-codec:a", "libmp3lame", "-q:a", "3", str(mp3)], check=True)
                data, ctype = mp3.read_bytes(), "audio/mpeg"
            else:
                data, ctype = out.read_bytes(), "audio/wav"
        log.info("speech %s %.2fs: %r", voice, time.time() - t0, text[:60])
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def stream(self, text, voice):
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("X-Sample-Rate", str(RATE))
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        t0 = time.time()
        first = None
        n = 0
        chunks = queue.Queue()
        cancel = threading.Event()

        def job():
            try:
                for chunk in ENGINE.stream(text, voice):
                    if cancel.is_set():
                        break
                    chunks.put(to_pcm16(chunk))
            except Exception:  # noqa: BLE001 (logged; the stream just ends)
                log.exception("stream failed")
            finally:
                chunks.put(None)

        JOBS.put(job)
        while (data := chunks.get()) is not None:
            if first is None:
                first = time.time() - t0
            n += len(data) // 2
            try:
                self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                # The listener moved on (the user talked over it): stop making audio.
                cancel.set()
                log.info("stream %s cut after %.2fs of audio", voice, n / RATE)
                return
        try:
            self.wfile.write(b"0\r\n\r\n")
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass
        log.info("stream %s first sound %.2fs, %.2fs of audio in %.2fs: %r", voice, first or 0.0,
                 n / RATE, time.time() - t0, text[:60])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=18090)
    ap.add_argument("--caramel", default=str(Path.home() / "Developer" / "caramel-2"))
    a = ap.parse_args()
    logging.basicConfig(level=logging.INFO, format="%(asctime)s %(message)s")
    ready = threading.Event()
    threading.Thread(target=model_thread, args=(a.caramel, ready), name="caramel", daemon=True).start()
    ready.wait()
    log.info("listening on 127.0.0.1:%d", a.port)
    ThreadingHTTPServer(("127.0.0.1", a.port), Handler).serve_forever()


if __name__ == "__main__":
    main()
