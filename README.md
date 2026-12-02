# swen

A Windows desktop app for a daily news digest from RSS.

Work in progress: the app reads the feeds in [`feeds.json`](feeds.json) and writes a digest of about 10 top stories, one entry per event, with a short English summary and its sources. A story the model judges to be pending (a proposal, a vote, a forecast) is marked Conditional, and one that is only claimed or disputed is marked Unverified. Click a source name to open the article in your browser. The digest is written the first time you open the app each day, and again when you press Refresh. While swen is running it also writes it by itself from 07:00 local time, and tries again at 08:00, 12:00 and 19:00 if that fails. A time missed while the computer slept is made up when it wakes. After a rejected key it waits for a new one. You can turn this off in Settings. Without an API key the app lists the newest stories as they come.

Closing the window asks whether swen should keep running in the system tray or quit, and can remember the answer. Change that in Settings, where you can also have swen start with Windows, hidden in the tray if you like. In the tray, click the icon to open the window, or right-click it to quit.

The digest needs a [DeepSeek](https://platform.deepseek.com/) API key: open Settings with the gear icon and save it. The key is kept in Windows Credential Manager. Each digest is a paid request, which sends the headlines, publishers and opening text of the stories of the last 36 hours to DeepSeek. Summaries are written by a model and can be wrong, so check the sources.

The feed list is built into the app, so rebuild after editing it.

## Run from source

Needs Rust (MSVC toolchain), the Visual Studio C++ build tools, WebView2 and the Tauri CLI (`cargo install tauri-cli --version "^2"`).

```sh
cargo tauri dev
```

See [testing](docs/testing.md) for the checks.

## License

[MIT](LICENSE)
