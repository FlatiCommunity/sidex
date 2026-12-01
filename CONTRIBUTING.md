# Contributing to SideX

Contributions to SideX are welcome in the fork repository.

## Quick Start

```bash
git clone https://github.com/FlatiCommunity/sidex.git
cd sidex
npm ci
npm run tauri -- dev
```

See the [README](./README.md) for full prerequisites. The editor runs standalone; the AI chat panel additionally needs the agent server built (Go 1.26+) and a model provider of your own — see [AI agent server](./README.md#optional-ai-agent-server).

## How to Contribute

1. **Fork** the repo
2. **Create a branch** — `git checkout -b my-fix`
3. **Make your changes** and test with `npm run tauri dev`
4. **Submit a PR** with a clear description of what you changed and why

Include relevant checks and their results. See [Validation](docs/VALIDATION.md) for verification requirements.

## What to Work On

Check [Issues](https://github.com/FlatiCommunity/sidex/issues) for fork-specific work. The [upstream issue tracker](https://github.com/Sidenai/sidex/issues) is a source of additional proposals and bug reports.

## Code Guidelines

### TypeScript
- Follow the existing VSCode patterns in the codebase
- Use `.js` extensions on imports (ES modules)
- Use VSCode's DI pattern with `@inject` decorators

### Rust
- Commands go in `src-tauri/src/commands/`
- Register new commands in `src-tauri/src/lib.rs`
- Use `Result<T, String>` for command return types
- Use `tokio` for async work

### Go (`sidexai/sidex-server`)
- This is the agent server: agent loop, tools, MCP, memory, context compression
- Build with `go build -tags fts5 -o sidex-server ./cmd/server` from `sidexai/sidex-server`
- It must keep working with no account and no hosted service — credentials come from its process environment only (`SIDEX_PROVIDER_<PROVIDER>_KEY` / `_BASE_URL` / `_AUTH`), never a config file
- Test against a provider you have your own credentials for; there's no shared or hosted backend to test against

### General
- Keep PRs focused — one feature or fix per PR when possible
- If you're making a big architectural change, open an issue first to discuss

## Project Layout

- `src/vs/` — The VSCode workbench (TypeScript)
- `src-tauri/src/` — Rust backend replacing Electron
- `sidexai/sidex-server/` — Go agent server (chat, tools, MCP, memory)
- `crates/` — Rust support crates: agent tools, context engine, git, LSP, DAP, terminal, extensions, and more
- `ARCHITECTURE.md` — How VSCode's architecture maps to Tauri

## Questions?

Use the [fork issue tracker](https://github.com/FlatiCommunity/sidex/issues) for setup questions and development coordination.

## License

By contributing, you agree that your contributions will be licensed under the MIT License.
