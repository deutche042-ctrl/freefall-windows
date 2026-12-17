"""Anthropic Messages API (streaming SSE) over httpx."""

from __future__ import annotations

import asyncio
from typing import AsyncIterator, Callable, Sequence

from ._http import sse_json
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

API_VERSION = "2023-06-01"
# The only URL a Claude Console sign-in token is ever sent to.
ANTHROPIC_API = "https://api.anthropic.com/v1"


def build_payload(model: str, messages: list[Message], images: Sequence[Frame], max_tokens: int) -> dict:
    system = "\n\n".join(m.content for m in messages if m.role == "system")
    convo: list[dict] = []
    for m in messages:
        if m.role == "system":
            continue
        convo.append({"role": m.role, "content": [{"type": "text", "text": m.content}]})
    if images:
        if not convo or convo[-1]["role"] != "user":
            convo.append({"role": "user", "content": []})
        blocks = [
            {"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.b64()}} for f in images
        ]
        # Images before the text of the last user turn, as Anthropic recommends.
        convo[-1]["content"] = blocks + convo[-1]["content"]
    payload = {"model": model, "max_tokens": max_tokens, "messages": convo, "stream": True}
    if system:
        payload["system"] = system
    return payload


class AnthropicProvider:
    supports_images = True
    supports_audio_in = False

    def __init__(
        self,
        model: str,
        api_key: str | None,
        base_url: str,
        sign_in_token: Callable[[], str | None] | None = None,
    ):
        self.model = model
        self.name = f"anthropic:{model}"
        self._key = api_key
        self.base_url = base_url
        # Claude Console sign-in (freefall.claude_signin): asked for a token per
        # request when there is no API key. Only for Anthropic's own API.
        self._sign_in_token = sign_in_token
        self.timing = StreamTiming()

    async def _auth_headers(self) -> dict[str, str]:
        if self._key:
            return {"x-api-key": self._key}
        token = await asyncio.to_thread(self._sign_in_token) if self._sign_in_token else None
        if token:
            return {"authorization": f"Bearer {token}"}
        raise ProviderError(
            "no Anthropic API key (set ANTHROPIC_API_KEY) and no Claude Console sign-in "
            "(Start menu > Freefall, or `ant auth login`)"
        )

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        headers = await self._auth_headers()
        self.timing = StreamTiming()
        headers |= {"anthropic-version": API_VERSION, "content-type": "application/json"}
        payload = build_payload(self.model, messages, images, max_tokens)
        events = sse_json(
            f"{self.base_url}/messages",
            headers=headers,
            payload=payload,
            timing=self.timing,
            base_url=self.base_url,
            model_spec=self.name,
        )
        try:
            async for text in self._texts(events):
                yield text
        except ProviderError as exc:
            raise plain_error(exc, signed_in=not self._key) from exc

    async def _texts(self, events) -> AsyncIterator[str]:
        async for ev in events:
            kind = ev.get("type")
            if kind == "content_block_delta":
                delta = ev.get("delta")
                if not isinstance(delta, dict):
                    raise ProviderError("Anthropic sent an invalid content block delta")
                if delta.get("type") != "text_delta":
                    continue
                text = delta.get("text")
                if not isinstance(text, str):
                    raise ProviderError("Anthropic sent an invalid content block delta")
                if text:
                    self.timing.mark_token()
                    yield text
            elif kind == "message_start":
                usage = ev.get("message", {}).get("usage", {})
                self.timing.input_tokens = usage.get("input_tokens")
            elif kind == "message_delta":
                self.timing.output_tokens = ev.get("usage", {}).get("output_tokens")
                if (ev.get("delta") or {}).get("stop_reason") == "max_tokens":
                    self.timing.truncated = True
            elif kind == "error":
                raise ProviderError(f"Anthropic error: {ev.get('error', {}).get('type', 'unknown')}")
            elif kind == "message_stop":
                self.timing.mark_done()
                return
        raise ProviderError("Anthropic stream ended before message_stop")


CREDITS_USED_UP = (
    "Your Claude Console credits are used up, so Freefall stopped. Nothing was charged: a refused request is "
    "not billed. Max plan API credits arrive each month (claude.ai > Settings > Billing)."
)
SIGN_IN_EXPIRED = (
    "The Claude Console sign-in has run out. Close the Freefall brain window, then open Freefall from the "
    "Start menu to sign in again."
)


def plain_error(exc: ProviderError, *, signed_in: bool) -> ProviderError:
    """The two Anthropic errors a user can act on, in plain words; others as they are."""
    text = str(exc)
    if "credit balance is too low" in text.lower():
        return ProviderError(CREDITS_USED_UP)
    if signed_in and text.startswith("HTTP 401"):
        from .. import claude_signin

        claude_signin.forget_cached_token()
        return ProviderError(SIGN_IN_EXPIRED)
    return exc


def create(model: str, config) -> AnthropicProvider:
    key = config.api_key("anthropic")
    base_url = config.base_url("anthropic")
    sign_in = None
    if not key and base_url.rstrip("/") == ANTHROPIC_API:
        from .. import claude_signin

        sign_in = claude_signin.access_token
    return AnthropicProvider(model, key, base_url, sign_in)
