# Move to async_unix v0.3.1

- STATUS: CLOSED
- PRIORITY: 70
- TAGS: release

async_unix v0.3.1 fixes a timer that fired one max_wait late after an early
wake of the kernel timer (its task 20261210-460001). Pins moved: async_unix
v0.3.1, async_websocket v0.1.1, async_ssl v0.1.1. No code change; make check
passes.
