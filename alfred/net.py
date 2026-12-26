"""HTTP. The ONLY module that imports requests (lazily)."""
from __future__ import annotations

import json as _json
from dataclasses import dataclass
from typing import Any, Mapping
from urllib.parse import urlsplit

from alfred import AlfredError


class NetError(AlfredError):
    """Message is speakable: 'I could not reach <host>.' / '<host> answered 503.'"""


UA = "Alfred/11 (personal assistant)"
_backend: Any = None


@dataclass
class Response:
    status: int
    text: str = ""
    content: bytes = b""

    def json(self) -> Any:
        return _json.loads(self.text)


def _host(url: str) -> str:
    """Only the host is ever spoken or logged: a full URL can carry a key."""
    return urlsplit(url).hostname or "the server"


def request(method: str, url: str, *, params: Mapping[str, Any] | None = None, json: Any = None,
            data: Mapping[str, Any] | None = None, headers: Mapping[str, str] | None = None,
            timeout: float = 10.0, max_bytes: int | None = None) -> Response:
    """Does not raise on 4xx/5xx; the four helpers below do (NetError). Raises
    NetError when the host cannot be reached (any OSError, which covers every
    requests error) or the body is larger than max_bytes."""
    try:
        if _backend is not None:
            reply = _backend.request(method, url, params=params, json=json, data=data,
                                     headers=headers, timeout=timeout)
            body = reply.content
        else:
            import requests
            with requests.request(method, url, params=params, json=json, data=data,
                                  headers={"User-Agent": UA, **(headers or {})},
                                  timeout=timeout, stream=True) as raw:
                body = b""
                for chunk in raw.iter_content(65536):
                    body += chunk
                    if max_bytes is not None and len(body) > max_bytes:
                        break
                try:      # utf-8 first: requests assumes latin-1 for text/* with no charset
                    text = body.decode("utf-8")
                except UnicodeDecodeError:
                    text = body.decode("latin-1")
                reply = Response(raw.status_code, text, body)
    except OSError as exc:      # every requests error is an OSError
        raise NetError(f"I could not reach {_host(url)}.") from exc
    if max_bytes is not None and len(body) > max_bytes:
        raise NetError(f"The file from {_host(url)} is too large.")
    return reply


def _checked(method: str, url: str, **kw: Any) -> Response:
    reply = request(method, url, **kw)
    if reply.status >= 400:
        raise NetError(f"{_host(url)} answered {reply.status}.")
    return reply


def _parsed(reply: Response, url: str) -> Any:
    try:
        return reply.json()
    except ValueError as exc:
        raise NetError(f"{_host(url)} sent an answer I could not read.") from exc


def get_json(url: str, *, params: Mapping[str, Any] | None = None,
             headers: Mapping[str, str] | None = None, timeout: float = 8.0) -> Any:
    return _parsed(_checked("GET", url, params=params, headers=headers, timeout=timeout), url)


def get_text(url: str, *, params: Mapping[str, Any] | None = None,
             headers: Mapping[str, str] | None = None, timeout: float = 8.0) -> str:
    return _checked("GET", url, params=params, headers=headers, timeout=timeout).text


def get_bytes(url: str, *, params: Mapping[str, Any] | None = None,
              headers: Mapping[str, str] | None = None, timeout: float = 15.0,
              max_bytes: int = 20_000_000) -> bytes:
    return _checked("GET", url, params=params, headers=headers, timeout=timeout,
                    max_bytes=max_bytes).content


def post_json(url: str, *, json: Any = None, data: Mapping[str, Any] | None = None,
              headers: Mapping[str, str] | None = None, timeout: float = 10.0) -> Any:
    reply = _checked("POST", url, json=json, data=data, headers=headers, timeout=timeout)
    return _parsed(reply, url) if reply.text.strip() else None


def use(backend: Any) -> None:
    """Tests: backend.request(method, url, **kw) -> Response. None restores requests."""
    global _backend
    _backend = backend
