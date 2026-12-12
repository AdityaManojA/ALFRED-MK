"""Local / OpenAI-compatible LLM client used by the offline pipeline.

Routes chat requests to one of three backends chosen in ``api_keys.json``:
Ollama's native API, or any OpenAI-compatible server (LM Studio, Jan, llama.cpp,
vLLM) and OpenRouter, which share the ``/v1/chat/completions`` shape. Supports
blocking calls, plain text generation and sentence-at-a-time streaming, and can
start a local Ollama server and confirm the requested model is pulled.
"""
from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import time
from pathlib import Path
from typing import Callable, Generator

import requests


def get_base_dir() -> Path:
    """Return the app root: the executable's folder when frozen, else the repo root."""
    if getattr(sys, "frozen", False):
        return Path(sys.executable).resolve().parent
    return Path(__file__).resolve().parent.parent


BASE_DIR = get_base_dir()
CONFIG_PATH = BASE_DIR / "config" / "api_keys.json"

_DEFAULTS = {
    "ollama_url": "http://localhost:11434",
    "ollama_model": "llama3.2",
    "openai_url": "http://localhost:1234/v1",
    "openai_model": "local-model",
    "openrouter_url": "https://openrouter.ai/api/v1",
    "openrouter_model": "anthropic/claude-3.5-sonnet",
}

_OPENAI_ALIASES = {"openai", "lmstudio", "jan", "llamacpp", "localai", "vllm", "llama.cpp"}


def _load_config() -> dict:
    """Load the JSON config file, returning {} on any error."""
    try:
        data = json.loads(CONFIG_PATH.read_text(encoding="utf-8"))
        return data if isinstance(data, dict) else {}
    except Exception:
        return {}


def get_llm_provider() -> str:
    """Returns 'ollama', 'openai', or 'openrouter'."""
    raw = str(_load_config().get("llm_provider", "ollama")).strip().lower()
    if raw == "ollama":
        return "ollama"
    if raw == "openrouter":
        return "openrouter"
    if raw in _OPENAI_ALIASES:
        return "openai"
    return "ollama"


def get_llm_settings() -> tuple[str, str]:
    """Returns (base_url, model_name)."""
    cfg = _load_config()
    provider = get_llm_provider()
    if provider == "openrouter":
        url = cfg.get("llm_url") or _DEFAULTS["openrouter_url"]
        model = cfg.get("llm_model") or _DEFAULTS["openrouter_model"]
    elif provider == "openai":
        url = cfg.get("llm_url") or _DEFAULTS["openai_url"]
        model = cfg.get("llm_model") or _DEFAULTS["openai_model"]
    else:
        url = cfg.get("llm_url") or _DEFAULTS["ollama_url"]
        model = cfg.get("llm_model") or _DEFAULTS["ollama_model"]
    return url.rstrip("/"), model


def _chat_endpoint(url: str) -> str:
    """Return the OpenAI-compatible chat completions URL for a base ``url``."""
    base = url.rstrip("/")
    if base.endswith("/v1"):
        return base + "/chat/completions"
    return base + "/v1/chat/completions"


def _models_endpoint(url: str) -> str:
    base = url.rstrip("/")
    return (base + "/models") if base.endswith("/v1") else (base + "/v1/models")


def _get_headers(provider: str) -> dict:
    """Build HTTP headers for ``provider``, including its API key and OpenRouter attribution."""
    headers = {"Content-Type": "application/json"}
    cfg = _load_config()
    if provider == "openrouter":
        key = cfg.get("openrouter_api_key") or os.environ.get("OPENROUTER_API_KEY")
        if key:
            headers["Authorization"] = f"Bearer {key}"
        headers["HTTP-Referer"] = "https://localhost"
        headers["X-Title"] = "Alfred"
    elif provider == "openai":
        key = cfg.get("openai_api_key") or os.environ.get("OPENAI_API_KEY")
        if key:
            headers["Authorization"] = f"Bearer {key}"
    return headers


# --- server lifecycle ------------------------------------------------------
def ensure_ollama_running(timeout: float = 30.0) -> bool:
    """For Ollama: ping /api/tags; auto-launch 'ollama serve' if not running."""
    provider = get_llm_provider()
    if provider == "openrouter":
        cfg = _load_config()
        return bool(cfg.get("openrouter_api_key") or os.environ.get("OPENROUTER_API_KEY"))

    url, _model = get_llm_settings()
    if provider == "openai":
        try:
            return requests.get(_models_endpoint(url), timeout=5).status_code == 200
        except Exception:
            return False

    def _up() -> bool:
        try:
            return requests.get(url + "/api/tags", timeout=3).status_code == 200
        except Exception:
            return False

    if _up():
        return True
    try:
        subprocess.Popen(
            ["ollama", "serve"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    except Exception:
        return False
    deadline = time.time() + timeout
    while time.time() < deadline:
        time.sleep(1.0)
        if _up():
            return True
    return False


def warmup_model(system_prompt: str = "") -> bool:
    """Pre-load the model AND prime Ollama's KV prefix cache."""
    provider = get_llm_provider()
    if provider == "openrouter":
        return True
    url, model = get_llm_settings()
    try:
        if provider == "openai":
            requests.post(
                _chat_endpoint(url),
                json={"model": model, "messages": [{"role": "user", "content": "hi"}], "max_tokens": 1},
                headers=_get_headers(provider),
                timeout=30,
            ).raise_for_status()
        else:
            requests.post(
                url + "/api/chat",
                json={
                    "model": model,
                    "messages": [{"role": "system", "content": system_prompt}],
                    "stream": False,
                    "keep_alive": -1,
                    "options": {"num_predict": 1},
                },
                timeout=30,
            ).raise_for_status()
        return True
    except Exception:
        return False


def check_model_available(log: Callable[[str], None] | None = None) -> bool:
    """Returns True if the configured model is already pulled in Ollama."""
    if get_llm_provider() != "ollama":
        return True
    url, model = get_llm_settings()
    try:
        data = requests.get(url + "/api/tags", timeout=5).json()
    except Exception:
        return True  # unreachable Ollama is non-blocking
    base = model.split(":")[0]
    pulled = {str(m.get("name", "")).split(":")[0] for m in data.get("models", [])}
    if base in pulled:
        return True
    if log:
        log(f"Model not found locally. Run: ollama pull {model}")
    return False


# --- helpers ---------------------------------------------------------------
def _parse_arguments(raw):
    if isinstance(raw, (dict, list)):
        return raw
    try:
        return json.loads(raw)
    except Exception:
        return raw


def _normalise_tool_calls(tool_calls) -> list:
    out = []
    for tc in tool_calls or []:
        fn = tc.get("function", {}) or {}
        out.append({
            "id": tc.get("id"),
            "function": {"name": fn.get("name"), "arguments": _parse_arguments(fn.get("arguments"))},
        })
    return out


_SENTENCE_BOUNDARY = re.compile(r"(.*?[.!?])(?=\s)", re.DOTALL)


def _drain_sentences(buffer: str):
    """Yield (sentence, remaining_buffer) pairs for every complete sentence in buffer."""
    sentences = []
    pos = 0
    while True:
        m = _SENTENCE_BOUNDARY.match(buffer, pos)
        if not m:
            break
        sentences.append(m.group(1).strip())
        pos = m.end()
        while pos < len(buffer) and buffer[pos].isspace():
            pos += 1
    return sentences, buffer[pos:]


# --- blocking calls --------------------------------------------------------
def call_llm(messages: list, tools: list | None = None, timeout: float = 120) -> dict:
    """Non-streaming chat request. Routes to Ollama, OpenAI, or OpenRouter backend."""
    provider = get_llm_provider()
    url, model = get_llm_settings()

    if provider in ("openai", "openrouter"):
        payload = {"model": model, "messages": messages, "max_tokens": 300}
        if tools:
            payload["tools"] = tools
            payload["tool_choice"] = "auto"
        try:
            resp = requests.post(_chat_endpoint(url), json=payload, headers=_get_headers(provider), timeout=timeout)
            resp.raise_for_status()
            data = resp.json()
        except Exception as e:
            raise RuntimeError(f"{provider.capitalize()} LLM call failed: {e}") from e
        msg = data["choices"][0]["message"]
        return {
            "content": (msg.get("content") or "").strip(),
            "tool_calls": _normalise_tool_calls(msg.get("tool_calls")),
        }

    # ollama
    payload = {"model": model, "messages": messages, "stream": False, "keep_alive": -1}
    if tools:
        payload["tools"] = tools
    attempts = 0
    while True:
        attempts += 1
        try:
            resp = requests.post(url + "/api/chat", json=payload, timeout=timeout)
            resp.raise_for_status()
            msg = resp.json().get("message", {})
            return {"content": (msg.get("content") or "").strip(), "tool_calls": msg.get("tool_calls", [])}
        except requests.exceptions.Timeout as e:
            raise RuntimeError("Ollama request timed out") from e
        except requests.exceptions.ConnectionError as e:
            if attempts == 1 and ensure_ollama_running():
                continue
            raise RuntimeError("Cannot connect to Ollama. Is it running?") from e
        except requests.exceptions.HTTPError as e:
            code = getattr(e.response, "status_code", "?")
            raise RuntimeError(f"Ollama HTTP error: {code}") from e
        except Exception as e:
            raise RuntimeError(f"LLM call failed: {e}") from e


def call_llm_text(prompt: str, system: str = "", model: str | None = None, timeout: float = 120) -> str:
    """Simple text-only generation (no tools)."""
    provider = get_llm_provider()
    url, cfg_model = get_llm_settings()
    model = model or cfg_model
    messages = ([{"role": "system", "content": system}] if system else []) + [{"role": "user", "content": prompt}]
    try:
        if provider in ("openai", "openrouter"):
            resp = requests.post(
                _chat_endpoint(url),
                json={"model": model, "messages": messages, "max_tokens": 600},
                headers=_get_headers(provider),
                timeout=timeout,
            )
            resp.raise_for_status()
            return (resp.json()["choices"][0]["message"].get("content") or "").strip()
        resp = requests.post(
            url + "/api/chat",
            json={"model": model, "messages": messages, "stream": False, "keep_alive": -1, "options": {"num_predict": 600}},
            timeout=timeout,
        )
        resp.raise_for_status()
        return (resp.json().get("message", {}).get("content") or "").strip()
    except Exception as e:
        raise RuntimeError(f"LLM text call failed: {e}") from e


# --- streaming -------------------------------------------------------------
def _stream_openai(messages, tools, timeout, url, model, provider) -> Generator[dict, None, None]:
    """Streaming backend for OpenAI and OpenRouter endpoints."""
    payload = {"model": model, "messages": messages, "stream": True}
    if tools:
        payload["tools"] = tools
        payload["tool_choice"] = "auto"
    try:
        resp = requests.post(_chat_endpoint(url), json=payload, headers=_get_headers(provider), timeout=timeout, stream=True)
    except requests.exceptions.ConnectionError as e:
        raise RuntimeError("Cannot reach OpenAI-compatible server") from e

    full = ""
    buffer = ""
    frags: dict[int, dict] = {}
    stop = False
    for raw in resp.iter_lines():
        if not raw:
            continue
        line = raw.decode() if isinstance(raw, bytes) else raw
        if not line.startswith("data:"):
            continue
        body = line[len("data:"):].strip()
        if body == "[DONE]":
            break
        try:
            choice = json.loads(body)["choices"][0]
        except Exception:
            continue
        delta = choice.get("delta", {}) or {}
        piece = delta.get("content") or ""
        if piece:
            full += piece
            buffer += piece
            sentences, buffer = _drain_sentences(buffer)
            for s in sentences:
                if s:
                    yield {"type": "sentence", "text": s}
        for tc in delta.get("tool_calls", []) or []:
            idx = tc.get("index", 0)
            slot = frags.setdefault(idx, {"id": None, "name": "", "arguments": ""})
            if tc.get("id"):
                slot["id"] = tc["id"]
            fn = tc.get("function", {}) or {}
            if fn.get("name"):
                slot["name"] += fn["name"]
            if fn.get("arguments"):
                slot["arguments"] += fn["arguments"]
        if choice.get("finish_reason"):
            stop = True
            break
    tail = buffer.strip()
    if tail:
        yield {"type": "sentence", "text": tail}
    tool_calls = [
        {"id": slot["id"], "function": {"name": slot["name"], "arguments": _parse_arguments(slot["arguments"])}}
        for _idx, slot in sorted(frags.items())
    ]
    yield {"type": "done", "content": full, "tool_calls": tool_calls}


def _stream_ollama(messages, tools, timeout, url, model) -> Generator[dict, None, None]:
    payload = {"model": model, "messages": messages, "stream": True, "keep_alive": -1}
    if tools:
        payload["tools"] = tools
    try:
        resp = requests.post(url + "/api/chat", json=payload, timeout=timeout, stream=True)
    except requests.exceptions.Timeout as e:
        raise RuntimeError("Ollama stream timed out") from e
    except requests.exceptions.ConnectionError as e:
        raise RuntimeError("Cannot connect to Ollama. Is it running?") from e

    full = ""
    buffer = ""
    tool_calls: list = []
    try:
        for raw in resp.iter_lines():
            if not raw:
                continue
            try:
                data = json.loads(raw.decode() if isinstance(raw, bytes) else raw)
            except Exception:
                continue
            msg = data.get("message", {}) or {}
            piece = msg.get("content") or ""
            if piece:
                full += piece
                buffer += piece
                sentences, buffer = _drain_sentences(buffer)
                for s in sentences:
                    if s:
                        yield {"type": "sentence", "text": s}
            if msg.get("tool_calls"):
                tool_calls = msg["tool_calls"]
            if data.get("done"):
                break
    except requests.exceptions.Timeout as e:
        raise RuntimeError("Ollama stream timed out") from e
    tail = buffer.strip()
    if tail:
        yield {"type": "sentence", "text": tail}
    yield {"type": "done", "content": full, "tool_calls": tool_calls}


def call_llm_stream(messages: list, tools: list | None = None, timeout: float = 120) -> Generator[dict, None, None]:
    """Streaming chat request. Routes to Ollama or OpenAI-compatible backend."""
    provider = get_llm_provider()
    url, model = get_llm_settings()
    if provider in ("openai", "openrouter"):
        yield from _stream_openai(messages, tools, timeout, url, model, provider)
    else:
        yield from _stream_ollama(messages, tools, timeout, url, model)
