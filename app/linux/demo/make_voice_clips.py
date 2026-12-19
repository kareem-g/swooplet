#!/usr/bin/env python3
"""Synthesize spoken demo clips with Swooplet's local Kokoro worker.

The tool keeps one local `kokoro_worker.py` process alive (protocol:
`TEXT_FILE<TAB>OUT_WAV` on stdin, `READY` then `OK <samples>` / `ERR <why>`
on stdout), accepts a JSON or tab-separated text script of utterances with
ids, optionally composes short phrases with pauses, and writes one WAV per
clip plus a manifest with durations and segment timings.

Subcommands:
  synth   Synthesize utterances from a script into WAV files + manifest.json.
  concat  Concatenate clips from a manifest with silence gaps (no ffmpeg).

Examples:
  python3 app/linux/demo/make_voice_clips.py synth app/linux/demo/demo_script.json \
      --out /tmp/opencode/demo-voice-clips --split-segments
  python3 app/linux/demo/make_voice_clips.py concat \
      --manifest /tmp/opencode/demo-voice-clips/manifest.json \
      --out /tmp/opencode/demo-voice-clips/timeline.wav \
      --timeline "long-horizon-task:0.5,mid-sentence-stop:0.6,mid-sentence-change"

The installed Swooplet worker exposes the af_heart voice only; voices other
than af_heart are rejected with a clear error. Runtime locations default to
the platform app-data classifiers folder and can be overridden by flags or
environment variables (SWOOPLET_KOKORO_ROOT, SWOOPLET_KOKORO_PYTHON,
SWOOPLET_KOKORO_WORKER, SWOOPLET_KOKORO_HF).
"""

from __future__ import annotations

import argparse
import datetime
import json
import math
import os
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import wave
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

APP_ID = "app.swooplet.desktop"
DEFAULT_VOICE = "af_heart"
SUPPORTED_VOICES = (DEFAULT_VOICE,)
DEFAULT_PAUSE_S = 0.25
DEFAULT_GAP_S = 0.3
ID_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]*$")
PAUSE_MARK_RE = re.compile(
    r"\[\[\s*pause(?:\s*=\s*([0-9]*\.?[0-9]+))?\s*\]\]", re.IGNORECASE
)


class ClipError(Exception):
    """User-facing error while reading a script, running Kokoro, or mixing."""


def app_data_classifiers_dir() -> Path:
    """Return the default Swooplet classifiers directory without hardcoding a user path."""
    env = os.environ.get("SWOOPLET_KOKORO_ROOT")
    if env:
        return Path(env).expanduser()
    if sys.platform == "darwin":
        base = Path.home() / "Library" / "Application Support" / APP_ID
    elif os.name == "nt":
        appdata = os.environ.get("APPDATA")
        base = (Path(appdata) if appdata else Path.home() / "AppData" / "Roaming") / APP_ID
    else:
        xdg = os.environ.get("XDG_DATA_HOME")
        root = Path(xdg).expanduser() if xdg else Path.home() / ".local" / "share"
        base = root / APP_ID
    return base / "classifiers"


def default_venv_python(root: Path) -> Path:
    if os.name == "nt":
        return root / "venv" / "Scripts" / "python.exe"
    return root / "venv" / "bin" / "python"


def parse_seconds(value: Any, where: str) -> float:
    try:
        seconds = float(value)
    except (TypeError, ValueError):
        raise ClipError(f"{where}: pause must be a number, got {value!r}")
    if not math.isfinite(seconds) or seconds < 0:
        raise ClipError(f"{where}: pause must be a finite non-negative number, got {value!r}")
    return seconds


def add_pause(segments: List[Dict[str, Any]], seconds: float) -> None:
    if seconds <= 0:
        return
    if segments and segments[-1]["kind"] == "pause":
        segments[-1]["duration_s"] += seconds
    else:
        segments.append({"kind": "pause", "duration_s": seconds})


def split_inline_pauses(text: str, default_pause: float, where: str) -> List[Dict[str, Any]]:
    """Turn text containing `[[pause=0.25]]` markers into speech/pause segments."""
    segments: List[Dict[str, Any]] = []
    cursor = 0
    for match in PAUSE_MARK_RE.finditer(text):
        before = text[cursor:match.start()].strip()
        if before:
            segments.append({"kind": "speech", "text": before})
        raw = match.group(1)
        pause = default_pause if raw is None else parse_seconds(raw, where)
        add_pause(segments, pause)
        cursor = match.end()
    tail = text[cursor:].strip()
    if tail:
        segments.append({"kind": "speech", "text": tail})
    return segments


def validate_id(clip_id: Any, where: str) -> str:
    if not isinstance(clip_id, str) or not clip_id.strip():
        raise ClipError(f"{where}: id must be a non-empty string")
    clip_id = clip_id.strip()
    if not ID_RE.match(clip_id):
        raise ClipError(
            f"{where}: id {clip_id!r} may only use letters, digits, '.', '_' and '-' "
            "and must start with a letter or digit"
        )
    return clip_id


def validate_voice(voice: Any, where: str, default_voice: str) -> str:
    if voice is None:
        voice = default_voice
    if not isinstance(voice, str) or not voice.strip():
        raise ClipError(f"{where}: voice must be a non-empty string")
    voice = voice.strip()
    if voice not in SUPPORTED_VOICES:
        raise ClipError(
            f"{where}: voice {voice!r} is not supported by Swooplet's local Kokoro worker "
            f"(available: {', '.join(SUPPORTED_VOICES)})"
        )
    return voice


def normalize_clip(raw: Any, where: str, default_voice: str, default_pause: float) -> Dict[str, Any]:
    if not isinstance(raw, dict):
        raise ClipError(f"{where}: each clip must be an object")
    clip_id = validate_id(raw.get("id"), where)
    where = f"clip {clip_id!r}"
    voice = validate_voice(raw.get("voice"), where, default_voice)
    role = raw.get("role")
    if role is not None and not isinstance(role, str):
        raise ClipError(f"{where}: role must be a string if given")
    meta = raw.get("meta")
    if meta is not None and not isinstance(meta, dict):
        raise ClipError(f"{where}: meta must be an object if given")
    allowed_top = {"id", "role", "voice", "meta", "text", "pause_after", "segments"}
    unknown_top = sorted(set(raw) - allowed_top)
    if unknown_top:
        raise ClipError(f"{where}: unknown field(s): {', '.join(unknown_top)}")

    segments: List[Dict[str, Any]] = []

    def add_text_segment(text: Any, seg_voice: Any, pause_after: Any, seg_where: str) -> None:
        if not isinstance(text, str):
            raise ClipError(f"{seg_where}: text must be a string")
        seg_voice = validate_voice(seg_voice, seg_where, voice)
        parsed = split_inline_pauses(text, default_pause, seg_where)
        if not parsed and not text.strip():
            raise ClipError(f"{seg_where}: text must not be empty")
        for part in parsed:
            if part["kind"] == "speech":
                part["voice"] = seg_voice
            segments.append(part)
        if pause_after is not None:
            add_pause(segments, parse_seconds(pause_after, seg_where))

    if "segments" in raw:
        if "text" in raw:
            raise ClipError(f"{where}: give either text or segments, not both")
        raw_segments = raw["segments"]
        if not isinstance(raw_segments, list) or not raw_segments:
            raise ClipError(f"{where}: segments must be a non-empty list")
        for index, seg in enumerate(raw_segments, 1):
            seg_where = f"{where} segment {index}"
            if isinstance(seg, str):
                add_text_segment(seg, None, None, seg_where)
                continue
            if not isinstance(seg, dict):
                raise ClipError(f"{seg_where}: must be an object or string")
            allowed = {"text", "pause_after", "pause", "voice"}
            unknown = sorted(set(seg) - allowed)
            if unknown:
                raise ClipError(f"{seg_where}: unknown field(s): {', '.join(unknown)}")
            if "text" in seg:
                if "pause" in seg:
                    raise ClipError(f"{seg_where}: use pause_after with text, not pause")
                add_text_segment(seg.get("text"), seg.get("voice"), seg.get("pause_after"), seg_where)
            elif "pause" in seg:
                if set(seg) - {"pause"}:
                    raise ClipError(f"{seg_where}: a pause-only segment cannot have other fields")
                add_pause(segments, parse_seconds(seg["pause"], seg_where))
            else:
                raise ClipError(f"{seg_where}: needs text or pause")
    elif "text" in raw:
        add_text_segment(raw.get("text"), voice, None, where)
    else:
        raise ClipError(f"{where}: needs text or segments")

    if "pause_after" in raw:
        add_pause(segments, parse_seconds(raw["pause_after"], where))

    if not any(seg["kind"] == "speech" for seg in segments):
        raise ClipError(f"{where}: needs at least one non-empty speech segment")

    return {
        "id": clip_id,
        "voice": voice,
        "role": role,
        "meta": meta,
        "segments": segments,
    }


def load_json_script(path: Path, default_voice: str, default_pause: float) -> List[Dict[str, Any]]:
    try:
        data = json.loads(path.read_text(encoding="utf-8-sig"))
    except OSError as exc:
        raise ClipError(f"could not read script {path}: {exc}")
    except json.JSONDecodeError as exc:
        raise ClipError(f"invalid JSON in {path}: {exc}")
    if isinstance(data, dict):
        for key in ("clips", "utterances", "lines"):
            if key in data:
                data = data[key]
                break
        else:
            raise ClipError(f"{path}: JSON object must contain a 'clips' list")
    if not isinstance(data, list):
        raise ClipError(f"{path}: script must be a list of clips or an object with 'clips'")
    if not data:
        raise ClipError(f"{path}: script has no clips")
    clips = [normalize_clip(item, f"{path.name} item {i}", default_voice, default_pause) for i, item in enumerate(data, 1)]
    return check_unique_ids(clips)


def load_text_script(path: Path, default_voice: str, default_pause: float) -> List[Dict[str, Any]]:
    try:
        lines = path.read_text(encoding="utf-8-sig").splitlines()
    except OSError as exc:
        raise ClipError(f"could not read script {path}: {exc}")
    clips: List[Dict[str, Any]] = []
    for lineno, raw in enumerate(lines, 1):
        stripped = raw.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if "\t" not in raw:
            raise ClipError(f"{path}:{lineno}: expected 'id<TAB>text'")
        clip_id, text = raw.split("\t", 1)
        clip_id = clip_id.strip()
        where = f"{path.name}:{lineno}"
        raw_clip = {"id": clip_id, "text": text}
        clips.append(normalize_clip(raw_clip, where, default_voice, default_pause))
    if not clips:
        raise ClipError(f"{path}: script has no utterances")
    return check_unique_ids(clips)


def check_unique_ids(clips: List[Dict[str, Any]]) -> List[Dict[str, Any]]:
    seen = set()
    for clip in clips:
        if clip["id"] in seen:
            raise ClipError(f"duplicate clip id: {clip['id']!r}")
        seen.add(clip["id"])
    return clips


def load_script(path: Path, default_voice: str, default_pause: float) -> List[Dict[str, Any]]:
    if path.suffix.lower() == ".json":
        return load_json_script(path, default_voice, default_pause)
    return load_text_script(path, default_voice, default_pause)


def resolve_runtime(args: argparse.Namespace) -> Tuple[Path, Path, Path, Path]:
    root = (
        Path(args.runtime_root).expanduser()
        if args.runtime_root
        else app_data_classifiers_dir()
    )
    if args.python:
        python = Path(args.python).expanduser()
    elif os.environ.get("SWOOPLET_KOKORO_PYTHON"):
        python = Path(os.environ["SWOOPLET_KOKORO_PYTHON"]).expanduser()
    else:
        python = default_venv_python(root)
    if args.worker:
        worker = Path(args.worker).expanduser()
    elif os.environ.get("SWOOPLET_KOKORO_WORKER"):
        worker = Path(os.environ["SWOOPLET_KOKORO_WORKER"]).expanduser()
    else:
        worker = root / "kokoro_worker.py"
    if args.hf_home:
        hf_home = Path(args.hf_home).expanduser()
    elif os.environ.get("SWOOPLET_KOKORO_HF"):
        hf_home = Path(os.environ["SWOOPLET_KOKORO_HF"]).expanduser()
    else:
        hf_home = root / "kokoro" / "hf"

    if not python.is_file():
        raise ClipError(
            f"Kokoro Python runtime not found: {python}\\n"
            "Pass --runtime-root / --python or set SWOOPLET_KOKORO_ROOT."
        )
    if not worker.is_file():
        raise ClipError(
            f"Kokoro worker not found: {worker}\\n"
            "Pass --runtime-root / --worker or set SWOOPLET_KOKORO_ROOT."
        )
    if not hf_home.is_dir():
        raise ClipError(
            f"Kokoro model cache not found: {hf_home}\\n"
            "Pass --runtime-root / --hf-home or set SWOOPLET_KOKORO_ROOT."
        )
    return root, python, worker, hf_home


class KokoroWorker:
    """Persistent stdin/stdout Kokoro worker (one model load per script)."""

    def __init__(
        self,
        python: Path,
        worker: Path,
        hf_home: Path,
        startup_timeout: float,
        request_timeout: float,
        verbose: bool = False,
    ) -> None:
        self.python = python
        self.worker = worker
        self.hf_home = hf_home
        self.startup_timeout = startup_timeout
        self.request_timeout = request_timeout
        self.verbose = verbose
        self._stderr_file = tempfile.TemporaryFile(mode="w+b")
        self._lines: "queue.Queue[Optional[str]]" = queue.Queue()
        self._counter = 0
        self._closed = False
        env = os.environ.copy()
        env.update(
            {
                "SWOOPLET_KOKORO_HF": str(hf_home),
                "HF_HOME": str(hf_home),
                "HF_HUB_CACHE": str(hf_home / "hub"),
                "HF_HUB_OFFLINE": "1",
                "TRANSFORMERS_OFFLINE": "1",
                "PYTHONUNBUFFERED": "1",
            }
        )
        try:
            self._proc = subprocess.Popen(
                [str(python), str(worker)],
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=self._stderr_file,
                text=True,
                encoding="utf-8",
                errors="replace",
                bufsize=1,
                env=env,
            )
        except OSError as exc:
            self._stderr_file.close()
            raise ClipError(f"could not start Kokoro worker with {python}: {exc}")
        assert self._proc.stdin is not None and self._proc.stdout is not None
        self._reader = threading.Thread(target=self._pump_stdout, daemon=True)
        self._reader.start()
        try:
            self._wait_ready()
        except Exception:
            self.close()
            raise

    def _pump_stdout(self) -> None:
        assert self._proc.stdout is not None
        try:
            for line in self._proc.stdout:
                self._lines.put(line.rstrip("\r\n"))
        except Exception:
            pass
        finally:
            self._lines.put(None)

    def _stderr_tail(self) -> str:
        try:
            self._stderr_file.flush()
            self._stderr_file.seek(0)
            text = self._stderr_file.read().decode("utf-8", "replace")
        except Exception:
            return ""
        lines = [line for line in text.splitlines() if line.strip()]
        return "\n".join(lines[-12:])

    def _next_line(self, timeout: float, what: str) -> str:
        try:
            line = self._lines.get(timeout=max(0.01, timeout))
        except queue.Empty:
            raise ClipError(f"timed out after {timeout:.0f}s waiting for Kokoro {what}")
        if line is None:
            tail = self._stderr_tail()
            detail = f"\nWorker stderr:\n{tail}" if tail else ""
            raise ClipError(f"Kokoro worker stopped while waiting for {what}{detail}")
        return line

    def _wait_ready(self) -> None:
        deadline = time.monotonic() + self.startup_timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise ClipError(f"timed out after {self.startup_timeout:.0f}s waiting for Kokoro READY")
            line = self._next_line(remaining, "READY")
            if line.strip() == "READY":
                return
            if line.startswith("ERR "):
                raise ClipError(f"Kokoro failed to start: {line[4:]}")
            # Ignore other startup chatter if the runtime prints any.

    def synthesize(self, text: str, out_wav: Path, scratch_dir: Path) -> None:
        if not text.strip():
            raise ClipError("cannot synthesize empty text")
        self._counter += 1
        text_path = (scratch_dir / f"text-{self._counter:06d}.txt").resolve()
        out_wav = out_wav.resolve()
        for label, path in (("text path", text_path), ("output path", out_wav)):
            if "\t" in str(path) or "\n" in str(path) or "\r" in str(path):
                raise ClipError(f"{label} cannot contain tabs or newlines: {path!r}")
        out_wav.parent.mkdir(parents=True, exist_ok=True)
        text_path.write_text(text, encoding="utf-8")
        try:
            assert self._proc.stdin is not None
            try:
                self._proc.stdin.write(f"{text_path}\t{out_wav}\n")
                self._proc.stdin.flush()
            except OSError as exc:
                raise ClipError(f"could not send request to Kokoro worker: {exc}")
            deadline = time.monotonic() + self.request_timeout
            while True:
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise ClipError(f"timed out after {self.request_timeout:.0f}s synthesizing {text!r}")
                line = self._next_line(remaining, f"synthesis of {text!r}")
                line = line.strip()
                if line.startswith("OK "):
                    if not out_wav.is_file() or out_wav.stat().st_size <= 44:
                        raise ClipError(f"Kokoro reported OK but did not write audio: {out_wav}")
                    return
                if line.startswith("ERR "):
                    raise ClipError(f"Kokoro could not synthesize {text!r}: {line[4:]}")
                if not line:
                    continue
                # Ignore unexpected non-protocol chatter lines.
        finally:
            try:
                text_path.unlink()
            except OSError:
                pass

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        proc = self._proc
        try:
            if proc.stdin is not None:
                try:
                    proc.stdin.close()
                except OSError:
                    pass
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.terminate()
                try:
                    proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    try:
                        proc.wait(timeout=2)
                    except subprocess.TimeoutExpired:
                        pass
        finally:
            if self.verbose:
                tail = self._stderr_tail()
                if tail:
                    print(f"[kokoro stderr]\n{tail}", file=sys.stderr)
            try:
                self._stderr_file.close()
            except OSError:
                pass

    def __enter__(self) -> "KokoroWorker":
        return self

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.close()


def read_wav(path: Path) -> Tuple[Tuple[int, int, int], bytes]:
    try:
        with wave.open(str(path), "rb") as wav:
            if wav.getcomptype() != "NONE":
                raise ClipError(f"compressed WAV is not supported: {path}")
            channels = wav.getnchannels()
            sample_width = wav.getsampwidth()
            sample_rate = wav.getframerate()
            raw = wav.readframes(wav.getnframes())
    except wave.Error as exc:
        raise ClipError(f"could not read WAV {path}: {exc}")
    if sample_width != 2:
        raise ClipError(f"expected 16-bit PCM WAV, got {sample_width * 8}-bit: {path}")
    frame_bytes = channels * sample_width
    if frame_bytes <= 0 or len(raw) % frame_bytes != 0:
        raise ClipError(f"WAV frames are malformed: {path}")
    return (channels, sample_width, sample_rate), raw


def write_wav(path: Path, params: Tuple[int, int, int], frames: bytes) -> None:
    channels, sample_width, sample_rate = params
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        with wave.open(str(path), "wb") as wav:
            wav.setnchannels(channels)
            wav.setsampwidth(sample_width)
            wav.setframerate(sample_rate)
            wav.writeframes(frames)
    except (OSError, wave.Error) as exc:
        raise ClipError(f"could not write WAV {path}: {exc}")


def silence_frames(params: Tuple[int, int, int], seconds: float) -> bytes:
    channels, sample_width, sample_rate = params
    frame_bytes = channels * sample_width
    count = int(round(seconds * sample_rate))
    # PCM16 silence is all zero bytes.
    return b"\x00" * (count * frame_bytes)


def synthesize_clip(
    worker: KokoroWorker,
    clip: Dict[str, Any],
    out_dir: Path,
    scratch_dir: Path,
    split_segments: bool,
) -> Dict[str, Any]:
    speech_cache: Dict[int, Tuple[Tuple[int, int, int], bytes, Optional[str]]] = {}
    params: Optional[Tuple[int, int, int]] = None
    speech_index = 0

    # Synthesize all speech first so we know the exact WAV parameters before
    # laying out any leading/middle/trailing pauses.
    for seg_index, seg in enumerate(clip["segments"]):
        if seg["kind"] != "speech":
            continue
        speech_index += 1
        temp_wav = scratch_dir / f"{clip['id']}-speech-{speech_index:02d}.wav"
        worker.synthesize(seg["text"], temp_wav, scratch_dir)
        seg_params, raw = read_wav(temp_wav)
        if params is None:
            params = seg_params
        elif seg_params != params:
            raise ClipError(
                f"clip {clip['id']!r}: segment WAV format {seg_params} does not match {params}"
            )
        seg_file: Optional[str] = None
        if split_segments:
            rel = f"segments/{clip['id']}-seg{speech_index:02d}.wav"
            dest = out_dir / rel
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(temp_wav, dest)
            seg_file = rel
        speech_cache[seg_index] = (seg_params, raw, seg_file)

    assert params is not None
    channels, sample_width, sample_rate = params
    frame_bytes = channels * sample_width
    chunks: List[bytes] = []
    manifest_segments: List[Dict[str, Any]] = []
    total_frames = 0
    for seg_index, seg in enumerate(clip["segments"]):
        if seg["kind"] == "speech":
            _, raw, seg_file = speech_cache[seg_index]
            nframes = len(raw) // frame_bytes
            start_s = total_frames / sample_rate
            chunks.append(raw)
            total_frames += nframes
            entry: Dict[str, Any] = {
                "index": seg_index + 1,
                "kind": "speech",
                "text": seg["text"],
                "voice": seg["voice"],
                "start_s": round(start_s, 6),
                "duration_s": round(nframes / sample_rate, 6),
                "end_s": round(total_frames / sample_rate, 6),
            }
            if seg_file:
                entry["file"] = seg_file
            manifest_segments.append(entry)
        else:
            seconds = float(seg["duration_s"])
            raw = silence_frames(params, seconds)
            nframes = len(raw) // frame_bytes
            start_s = total_frames / sample_rate
            chunks.append(raw)
            total_frames += nframes
            manifest_segments.append(
                {
                    "index": seg_index + 1,
                    "kind": "pause",
                    "duration_s": round(nframes / sample_rate, 6),
                    "start_s": round(start_s, 6),
                    "end_s": round(total_frames / sample_rate, 6),
                }
            )

    out_file = f"{clip['id']}.wav"
    out_path = out_dir / out_file
    write_wav(out_path, params, b"".join(chunks))
    full_text = " ".join(
        seg["text"].strip() for seg in clip["segments"] if seg["kind"] == "speech"
    )
    manifest_clip: Dict[str, Any] = {
        "id": clip["id"],
        "file": out_file,
        "voice": clip["voice"],
        "text": full_text,
        "sample_rate": sample_rate,
        "channels": channels,
        "sample_width_bytes": sample_width,
        "frames": total_frames,
        "duration_s": round(total_frames / sample_rate, 6),
        "segments": manifest_segments,
    }
    if clip["role"] is not None:
        manifest_clip["role"] = clip["role"]
    if clip["meta"] is not None:
        manifest_clip["meta"] = clip["meta"]
    return manifest_clip


def cmd_synth(args: argparse.Namespace) -> int:
    script_path = Path(args.script).expanduser()
    if not script_path.is_file():
        raise ClipError(f"script not found: {script_path}")
    default_voice = validate_voice(args.voice, "--voice", DEFAULT_VOICE)
    default_pause = parse_seconds(args.pause, "--pause")
    clips = load_script(script_path, default_voice, default_pause)
    _, python, worker_path, hf_home = resolve_runtime(args)
    out_dir = Path(args.out).expanduser().resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    manifest_clips: List[Dict[str, Any]] = []
    with tempfile.TemporaryDirectory(prefix="swooplet-voice-clips-") as scratch:
        scratch_dir = Path(scratch)
        with KokoroWorker(
            python=python,
            worker=worker_path,
            hf_home=hf_home,
            startup_timeout=args.startup_timeout,
            request_timeout=args.request_timeout,
            verbose=args.verbose,
        ) as worker:
            for clip in clips:
                info = synthesize_clip(
                    worker, clip, out_dir, scratch_dir, split_segments=args.split_segments
                )
                manifest_clips.append(info)
                print(
                    f"wrote {info['id']} -> {out_dir / info['file']} "
                    f"({info['duration_s']:.3f}s)",
                    flush=True,
                )

    manifest: Dict[str, Any] = {
        "version": 1,
        "generator": "make_voice_clips.py",
        "generated_at": datetime.datetime.now(datetime.timezone.utc)
        .replace(microsecond=0)
        .isoformat()
        .replace("+00:00", "Z"),
        "engine": "kokoro-worker",
        "voice": default_voice,
        "sample_rate": manifest_clips[0]["sample_rate"],
        "channels": manifest_clips[0]["channels"],
        "sample_width_bytes": manifest_clips[0]["sample_width_bytes"],
        "total_duration_s": round(sum(c["duration_s"] for c in manifest_clips), 6),
        "clips": manifest_clips,
    }
    manifest_path = out_dir / "manifest.json"
    temp_manifest = out_dir / "manifest.json.tmp"
    temp_manifest.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    os.replace(temp_manifest, manifest_path)
    print(f"manifest -> {manifest_path} ({len(manifest_clips)} clips)", flush=True)
    return 0


def parse_timeline(timeline: str) -> List[Tuple[str, Optional[float]]]:
    entries: List[Tuple[str, Optional[float]]] = []
    for raw in timeline.split(","):
        token = raw.strip()
        if not token:
            continue
        if ":" in token:
            clip_id, gap_str = token.split(":", 1)
            clip_id = clip_id.strip()
            if not clip_id:
                raise ClipError(f"timeline entry {token!r}: missing clip id")
            entries.append((clip_id, parse_seconds(gap_str.strip(), f"timeline entry {token!r}")))
        else:
            entries.append((token, None))
    if not entries:
        raise ClipError("timeline has no clips")
    return entries


def cmd_concat(args: argparse.Namespace) -> int:
    manifest_path = Path(args.manifest).expanduser().resolve()
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8-sig"))
    except OSError as exc:
        raise ClipError(f"could not read manifest {manifest_path}: {exc}")
    except json.JSONDecodeError as exc:
        raise ClipError(f"invalid JSON in {manifest_path}: {exc}")
    clips = manifest.get("clips") if isinstance(manifest, dict) else None
    if not isinstance(clips, list) or not clips:
        raise ClipError(f"{manifest_path}: manifest has no clips list")
    by_id: Dict[str, Dict[str, Any]] = {}
    for clip in clips:
        if not isinstance(clip, dict) or "id" not in clip or "file" not in clip:
            raise ClipError(f"{manifest_path}: malformed clip entry")
        by_id[str(clip["id"])] = clip
    default_gap = parse_seconds(args.gap, "--gap")
    if args.timeline:
        entries = parse_timeline(args.timeline)
    else:
        entries = [(str(clip["id"]), None) for clip in clips]

    params: Optional[Tuple[int, int, int]] = None
    chunks: List[bytes] = []
    total_frames = 0
    for index, (clip_id, explicit_gap) in enumerate(entries):
        clip = by_id.get(clip_id)
        if clip is None:
            raise ClipError(
                f"timeline references unknown clip {clip_id!r} (available: {', '.join(by_id)})"
            )
        wav_path = (manifest_path.parent / str(clip["file"])).resolve()
        clip_params, raw = read_wav(wav_path)
        if params is None:
            params = clip_params
        elif clip_params != params:
            raise ClipError(
                f"clip {clip_id!r}: WAV format {clip_params} does not match {params}"
            )
        assert params is not None
        frame_bytes = params[0] * params[1]
        chunks.append(raw)
        total_frames += len(raw) // frame_bytes
        is_last = index == len(entries) - 1
        if not is_last:
            gap = default_gap if explicit_gap is None else explicit_gap
            gap_raw = silence_frames(params, gap)
            chunks.append(gap_raw)
            total_frames += len(gap_raw) // frame_bytes
        elif explicit_gap is not None:
            gap_raw = silence_frames(params, explicit_gap)
            chunks.append(gap_raw)
            total_frames += len(gap_raw) // frame_bytes

    assert params is not None
    out_path = Path(args.out).expanduser().resolve()
    write_wav(out_path, params, b"".join(chunks))
    duration_s = total_frames / params[2]
    print(f"wrote {out_path} ({duration_s:.3f}s, {len(entries)} clips)", flush=True)
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    sub = parser.add_subparsers(dest="command", required=True)

    synth = sub.add_parser(
        "synth",
        help="synthesize WAV clips and manifest.json from a JSON or text script",
        description=(
            "Synthesize clips. A JSON script is a list of clip objects or an object "
            "with 'clips'; a text script is one 'id<TAB>text' utterance per line "
            "(blank lines and # comments ignored). Inline [[pause=0.25]] or [[pause]] "
            "markers and JSON segments/pause_after compose short phrases with pauses."
        ),
    )
    synth.add_argument("script", help="JSON or text script of utterances with ids")
    synth.add_argument("--out", required=True, help="directory for WAV clips and manifest.json")
    synth.add_argument(
        "--voice",
        default=DEFAULT_VOICE,
        help=f"default voice (installed local worker supports {DEFAULT_VOICE}; default: %(default)s)",
    )
    synth.add_argument(
        "--pause",
        type=float,
        default=DEFAULT_PAUSE_S,
        help="duration in seconds for a bare [[pause]] marker (default: %(default)s)",
    )
    synth.add_argument(
        "--runtime-root",
        default=None,
        help="Swooplet classifiers directory (default: $SWOOPLET_KOKORO_ROOT or platform app data)",
    )
    synth.add_argument("--python", default=None, help="Kokoro venv Python override")
    synth.add_argument("--worker", default=None, help="kokoro_worker.py path override")
    synth.add_argument("--hf-home", default=None, help="Kokoro model cache override")
    synth.add_argument(
        "--startup-timeout",
        type=float,
        default=180.0,
        help="seconds to wait for Kokoro READY (default: %(default)s)",
    )
    synth.add_argument(
        "--request-timeout",
        type=float,
        default=180.0,
        help="seconds to wait for each synthesis request (default: %(default)s)",
    )
    synth.add_argument(
        "--split-segments",
        action="store_true",
        help="also write each speech segment under <out>/segments/ and list it in the manifest",
    )
    synth.add_argument("--verbose", action="store_true", help="print worker stderr at exit")
    synth.set_defaults(func=cmd_synth)

    concat = sub.add_parser(
        "concat",
        help="concatenate manifest clips with silence gaps into one WAV (no ffmpeg needed)",
        description=(
            "Concatenate clips from a manifest. With --timeline, entries are comma-separated "
            "clip ids; append ':seconds' to set an explicit gap after that clip "
            "(otherwise --gap is used between clips, with no trailing gap unless explicit). "
            "Without --timeline, all manifest clips are used in order with --gap between them."
        ),
    )
    concat.add_argument("--manifest", required=True, help="manifest.json produced by synth")
    concat.add_argument("--out", required=True, help="output WAV path")
    concat.add_argument(
        "--timeline",
        default=None,
        help="comma-separated clip ids, optionally id:gap_after_seconds",
    )
    concat.add_argument(
        "--gap",
        type=float,
        default=DEFAULT_GAP_S,
        help="default silence in seconds between clips (default: %(default)s)",
    )
    concat.set_defaults(func=cmd_concat)
    return parser


def main(argv: Optional[List[str]] = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return int(args.func(args))
    except ClipError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    except KeyboardInterrupt:
        print("interrupted", file=sys.stderr)
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
