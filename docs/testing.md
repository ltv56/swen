# Testing

The schedule, from the repository root:

```sh
node --test tests/schedule.test.mjs
```

Run in `src-tauri/`:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

Load the real feeds (needs the network):

```sh
cargo test -- --ignored --nocapture
```

Write a digest from the real feeds with the saved key (a paid request):

```sh
cargo test writes_a_real_digest -- --ignored --nocapture
```

`cargo test -- --ignored` runs both network tests.

## By hand

1. `cargo tauri dev`: stories appear and the Refresh button is enabled again when the update ends.
2. Click a source name: the article opens in Reader View inside the app (with "Open in browser ↗" in the header, and an in-app browser fallback if the page cannot be extracted).
3. Close the app, go offline and start it: the saved stories show, with a "Could not update" note.
4. Without a saved key, Today shows a warning and the gear has a dot. Save a key in Settings: both go away, also after a restart. Saving an empty box shows an error.

The key is listed in Windows Credential Manager under `io.github.ltv56.swen`. Remove it there to start without a key (`cmdkey /list` shows it).

5. With a key: the digest appears after the feeds update. Restart: it shows at once and no new one is written. Refresh writes a new one. Some stories carry a Conditional or Unverified label next to the title. A digest saved by an older version shows without labels.
6. Save a wrong key and press Refresh: a red warning leads to Settings and the old digest stays.
7. Minimize the app and start it again: no second window, the first one comes back.
8. Close the window: swen asks, and Escape cancels. "Keep running" hides it to the tray, where a left click opens it and the right-click menu has "Open swen" and "Quit". With "Remember my choice" ticked it does not ask again, also after a restart.
9. Settings shows the saved choice under "When I close the window". Pick each of the three and close the window to see it apply.
10. Tick "Start swen when Windows starts" and sign in again: only the tray icon appears. Untick "Start hidden in the tray": the window opens too. Starting swen yourself always shows it. A build from source registers its own path, so untick it when done (it is the `swen` value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).
11. Leave swen in the tray over 07:00 (or set the computer clock): the new digest is there when you open it. With "Write it automatically from 07:00" off, it is written only when you open swen.

An installed swen that is running also blocks a build from source, so quit it first.

Stories and the digest are saved in `%APPDATA%\io.github.ltv56.swen\stories.db`. Delete it to start empty.
