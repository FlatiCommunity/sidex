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

## Native and transport

```sh
cargo fmt --all -- --check
cargo check -p sidex --lib --locked
cargo clippy -p sidex --lib --locked -- -D warnings
cargo test -p sidex-settings -p sidex-extensions -p sidex-remote -p sidex-theme -p sidex-git -p sidex-text --locked
cargo test -p sidex --lib --locked
bash scripts/tests/ssh-integration.sh
```

The SSH fixture requires OpenSSH client/server, Python 3, Cargo, and an appropriate local test account. It creates a disposable server, keys and agent, exercises host-key checks, binary SFTP, forwarding and PTY behavior, and cleans up its own resources. It does not require changing personal SSH configuration.

The native library tests include CLI parsing, pending window-target isolation, and native command helpers. A full library test build requires space for the Tauri test binary. The CI workflows also run broader lint and platform checks.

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
