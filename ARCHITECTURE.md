# SideX Architecture

SideX combines the MIT-licensed VS Code workbench with a Rust/Tauri desktop backend. The workbench runs in a native webview; desktop services and filesystem access are provided through Tauri IPC.

## Process model

| Component | Responsibility |
|---|---|
| TypeScript workbench (`src/`) | Editor, views, commands, settings, workspaces, and extension UI |
| Rust backend (`src-tauri/`) | Native windows, filesystem, terminal, Git, search, storage, network proxy, updates, and child-process supervision |
| Native Node extension host (`src-tauri/extension-host/`) | Runs supported Node extensions through the VS Code compatibility layer |
| Go agent server (`sidexai/sidex-server/`) | Local AI sessions, provider requests, tools, memory, and MCP |

Each editor window loads the local workbench URL. Startup arguments are parsed in `src-tauri/src/cli.rs`. Windows forwards subsequent launches to the running non-portable instance; launch targets are queued per window and consumed once. Workspace launches and explicit new-window requests create another editor window. Portable data profiles remain process-isolated.

## Source layout

| Path | Purpose |
|---|---|
| `src/main.ts` | Workbench startup and native window events |
| `src/vs/base/` | Shared utilities and browser primitives |
| `src/vs/platform/` | Platform services, dependency injection, configuration, commands |
| `src/vs/editor/` | Monaco editor and editor contributions |
| `src/vs/workbench/` | IDE shell, services, contributions, and extension API |
| `src-tauri/src/lib.rs` | Native initialization and registered IPC commands |
| `src-tauri/src/commands/` | Native command implementations |
| `crates/` | Shared Rust services and extension infrastructure |
| `sidexai/` | Local AI server and standalone terminal client |

The registered command list in `src-tauri/src/lib.rs` is the authoritative IPC surface. Native commands handle filesystem operations, terminal I/O, Git, storage, search, LSP/DAP integration, task execution, window management, providers, and extension-platform supervision. Window creation validates the local workbench origin rather than loading arbitrary pages into a privileged editor window.

## Extensions and remote workspaces

SideX supplies a native extension host and compatibility APIs. Extension compatibility depends on the APIs and runtime each extension uses; the [compatibility guide](docs/EXTENSION_COMPATIBILITY.md) describes the supported surface and limitations. SSH and WSL workspace access do not imply support for the proprietary VS Code remote extension host.

## Agent server

The desktop backend supervises the local Go server in `src-tauri/src/server.rs`. It selects a loopback port and passes the configured provider credentials through the child process environment. The UI obtains the local HTTP/WebSocket endpoint through native IPC. Provider configuration is handled by `src-tauri/src/commands/providers.rs`; supported authentication depends on the configured provider.

The local server has access to project tools and executes requests with the current user's permissions. Keep it bound to loopback. The standalone client and server setup are documented in [Sidex AI](sidexai/README.md).

The `sidex-agent` and `sidex-context` Rust crates provide local agent and context/indexing services.

## Further documentation

- [Build and development](README.md)
- [Packaging and distribution](docs/PACKAGING.md)
- [Extension compatibility](docs/EXTENSION_COMPATIBILITY.md)
- [Localization](docs/LOCALIZATION.md)
- [Validation](docs/VALIDATION.md)
