# SideX AI

SideX uses a local Go agent server for provider calls, streaming responses, tools, MCP, memory, and conversation sessions. The desktop application supervises the server; the standalone terminal client can connect to it directly.

## Development

Prerequisites: Go 1.26 or newer, a C compiler for SQLite/FTS5, Rust for the standalone client, and ripgrep on PATH.

From `sidexai/`:

```sh
cd sidex-server
go build -tags fts5 -o sidex-server ./cmd/server
```

Set `SIDEX_NO_AUTH=1` for the local standalone session and configure a supported provider using its environment variables. Start the server on loopback. The default port is 7433.

| Variable | Purpose |
|---|---|
| `SIDEX_PORT` | HTTP/WebSocket port |
| `SIDEX_BIND_ADDR` | Listen address; use `127.0.0.1` |
| `SIDEX_PROVIDER_<PROVIDER>_KEY` | Provider credential |
| `SIDEX_PROVIDER_<PROVIDER>_BASE_URL` | Provider endpoint |
| `SIDEX_PROVIDER_<PROVIDER>_AUTH` | Provider authentication mode, where supported |
| `SIDEX_NO_AUTH` | Local-only mode and metering behavior |

Keep credentials outside the repository. Do not expose the unauthenticated server to the network. The desktop application's provider settings are the preferred configuration for desktop use.

## Standalone CLI

From `sidexai/sidex-cli`:

```sh
cargo build --release
```

Use the resulting `sidex` binary (or `sidex.exe` on Windows):

```sh
sidex
sidex ask "explain this codebase"
sidex status
sidex --server ws://127.0.0.1:7433 --cwd .
```

Interactive commands: `/help`, `/stats`, `/clear`, `/quit` (also `/q` or `/exit`).

## Source layout

- `sidex-server/cmd/server/main.go`: server entry point and routes.
- `sidex-server/internal/ai/`: provider integrations.
- `sidex-server/internal/tools/`: agent tool implementation.
- `sidex-server/internal/memory/`: persistent memory.
- `sidex-server/internal/session/`: sessions.
- `sidex-cli/src/main.rs`: terminal client and interactive commands.
- `sidex-cli/src/config.rs`: client configuration.

See the [desktop architecture](../ARCHITECTURE.md) and [build instructions](../README.md) for the application integration.
