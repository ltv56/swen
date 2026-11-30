# Testing

Run in `src-tauri/`:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

Load the real feeds (needs the network):

```sh
cargo test -- --ignored --nocapture
```

## By hand

1. `cargo tauri dev`: stories appear and the Refresh button is enabled again when the update ends.
2. Click a source name: the article opens in the default browser.
3. Close the app, go offline and start it: the saved stories show, with a "Could not update" note.

Stories are saved in `%APPDATA%\io.github.ltv56.swen\stories.db`. Delete it to start empty.
