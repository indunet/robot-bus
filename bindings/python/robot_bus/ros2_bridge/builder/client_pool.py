"""Fixed-size pool of bus clients for one bridged ROS→bus route.

A bus service/action client owns one socket and serialises calls on it. Sharing one
client per route behind a lock therefore caps every route at one call in flight, which
is what ``.concurrency(n)`` lifts: each of the ``n`` slots owns its own client, and a
caller that finds them all busy waits (within its call deadline) for one to come back.
"""

from __future__ import annotations

import queue
from contextlib import contextmanager
from typing import Any, Callable, Iterator, Sequence


class ClientPool:
    def __init__(self, clients: Sequence[Any]) -> None:
        if not clients:
            raise ValueError("ClientPool needs at least one client")
        self._clients = tuple(clients)
        self._free: "queue.Queue[Any]" = queue.Queue()
        for client in clients:
            self._free.put(client)

    @classmethod
    def create(cls, make_client: Callable[[], Any], size: int) -> "ClientPool":
        return cls([make_client() for _ in range(max(1, int(size)))])

    def __len__(self) -> int:
        return len(self._clients)

    @property
    def clients(self) -> tuple:
        return self._clients

    @contextmanager
    def acquire(self, timeout: float) -> Iterator[Any]:
        """Check a client out for the duration of the ``with`` block."""
        try:
            client = self._free.get(timeout=max(timeout, 0.0))
        except queue.Empty:
            raise TimeoutError("timed out waiting for a free bus client") from None
        try:
            yield client
        finally:
            self._free.put(client)
