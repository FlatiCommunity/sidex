# Validation

Run checks from the repository root with the development dependencies installed. See [README](../README.md) and [Packaging](PACKAGING.md) for platform prerequisites. Check results apply to the exact source revision and platform exercised.

## Frontend and tooling

```sh
npm ci
npm run check
python3 -m unittest discover -s scripts/tests -p 'test_*.py'
npm run build
node scripts/validate-localization.mjs --dist
npx playwright install chromium
npm run test:browser
```

`npm run check` runs TypeScript checks, source-level tests, and localization validation. Browser tests use a temporary Vite preview server. Set `SIDEX_TEST_BROWSER` to use an installed Chromium executable. Production localization validation checks the emitted message index against the current source inventory.

The Python WSL helper tests require Linux paths and filesystem semantics. Run them on Linux (or inside a WSL distribution); they are explicitly skipped on other hosts.

## Native and transport

```sh
cargo fmt --all -- --check
cargo check -p sidex --lib --locked
cargo clippy -p sidex --lib --locked -- -D warnings
cargo test --workspace --locked
bash scripts/tests/ssh-integration.sh
```

The SSH fixture requires OpenSSH client/server, Python 3, Cargo, and an appropriate local test account. It creates a disposable server, keys and agent, exercises host-key checks, binary SFTP, forwarding and PTY behavior, and cleans up its own resources. It does not require changing personal SSH configuration.

The native library tests include CLI parsing, pending window-target isolation, and native command helpers. A full library test build requires space for the Tauri test binary. The CI workflows also run broader lint and platform checks.

## Go AI server

From `sidexai/sidex-server`, with Go 1.26 and a working C compiler for CGO:

```sh
CGO_ENABLED=1 go test -count=1 -tags fts5 ./...
```

The SQLite and tree-sitter dependencies require CGO. On Windows, use a compatible C toolchain available through `PATH` and set `$env:CGO_ENABLED = '1'` before running the Go command. The `internal/paths` and `internal/memdir` suites can also run independently without that compiler. CI runs the server suite with CGO and FTS5 enabled.

## Performance and correctness benchmarks

Run the optimized benchmarks with one test thread to reduce measurement noise:

```sh
cargo test -p sidex-text --test editor_bench --locked --release -- --nocapture --test-threads=1
cargo test -p sidex-context --test real_bench --locked --release -- --nocapture --test-threads=1
cargo run -p sidex-context --bin format_bench --locked --release
```

The editor workload covers loading a 100,000-line Unicode document, applying 1,000 edits with an immutable snapshot, literal and regex search with 5,000 matches, buffer search with 5,000 position conversions, and sparse diff of 10,000 lines. The context workload adds a generated 128-file Rust workspace, full indexing and BM25 retrieval alongside the real-crate chunking tests. Missing real-crate fixtures fail the corresponding tests. An in-memory BM25 workload separately measures removal and replacement of a 16-chunk file in a 2,048-chunk index, checks that stale terms disappear, and compares retrieval results and scores with a full rebuild. New workloads validate results on every iteration and report the median, minimum and maximum of five samples after one warm-up; fixture preparation is excluded. The tests workflow runs the workspace on its platform matrix and the optimized benchmarks sequentially on Linux. The real Rust and Go chunking tests retain release-only limits of five and ten seconds, respectively; the remaining timings are machine-specific observations. Compare repeated release runs on the same machine and toolchain. The format benchmark reports estimated token counts, not actual tokenizer output.

## Desktop acceptance

| Area | Required native verification |
| --- | --- |
| Windows | Cold and warm launches with file associations, files with spaces or Unicode, folder/workspace plus file arguments, `--goto`, `--diff`, `--new-window`, portable profile isolation, WebView2, installer scope, and window decorations. |
| macOS | Finder open events, startup on supported macOS versions, WKWebView compatibility, native menus and window behavior; signed/notarized distribution when credentials are available. |
| Linux | GTK/WebKit startup, native dialogs, X11/Wayland and GPU-driver combinations, including affected immutable distributions. Verify the actual packages and Flatpak launch separately. |
| Remote | Real WSL distributions and SSH hosts, selected workspace roots, binary files and terminals. Local-only operations must stay blocked for unsupported remote operations. |
| Extensions | Verify actual extension versions, activation, views, native dependencies, persistence, updates and removal. See [Extension compatibility](EXTENSION_COMPATIBILITY.md). |
| Releases | Verify platform artifacts, runtime architectures, checksums, signatures when configured, and the resulting installed applications. Package-manager publication requires separate submission. |

Chromium fixtures do not replace native WebView2, WKWebView, or WebKitGTK acceptance. A source change or an available workflow is not evidence that the corresponding native scenario has passed. Check the actual run results and the exact installed artifact before release.
