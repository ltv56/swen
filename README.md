# swen

A Windows desktop app for a daily news digest from RSS.

Work in progress: the app lists the newest stories from the feeds in [`feeds.json`](feeds.json). Stories are saved, so they show as soon as the app opens while the feeds update. Click a source name to open the article in your browser. It does not summarize stories yet.

The gear icon opens Settings, where you can save a DeepSeek API key for the coming daily digest. The key is kept in Windows Credential Manager.

The feed list is built into the app, so rebuild after editing it.

## Run from source

Needs Rust (MSVC toolchain), the Visual Studio C++ build tools, WebView2 and the Tauri CLI (`cargo install tauri-cli --version "^2"`).

```sh
cargo tauri dev
```

See [testing](docs/testing.md) for the checks.

## License

[MIT](LICENSE)
