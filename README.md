# swen

A Windows desktop app for a daily news digest from RSS.

Work in progress: the app lists the newest stories from the feeds in [`feeds.json`](feeds.json). Stories are saved, so they show as soon as the app opens while the feeds update. It does not summarize them yet.

The feed list is built into the app, so rebuild after editing it.

## Run from source

Needs Rust (MSVC toolchain), the Visual Studio C++ build tools, WebView2 and the Tauri CLI (`cargo install tauri-cli --version "^2"`).

```sh
cargo tauri dev
```

## License

[MIT](LICENSE)
