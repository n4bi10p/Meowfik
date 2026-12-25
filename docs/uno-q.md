# UNO Q installation

The 4 GB UNO Q was tested on 2026-12-25 with Debian 13, kernel 6.16.7-g0dd6551ae96b, four ARM64 cores and SQLite 3.54.1 with FTS5. The installation uses the existing Debian system.

The gateway binary is installed at `/home/arduino/.local/bin/meowfik`. State is under `/home/arduino/.local/share/meowfik` with mode 0700. Profile files are under `/home/arduino/.config/meowfik/profile`. The [systemd unit](../templates/systemd/meowfik-uno-q.service) runs as `arduino`, starts at boot and restarts on failure. The optional environment file is `/home/arduino/.config/meowfik/gateway.env`. Store provider credentials with mode 0600.

The Muse-capable ARM64 binary and [Muse profiles](../templates/inference/muse.toml) are installed and enabled on the board. The profile file is `/home/arduino/.config/meowfik/muse.toml` and reads its private key from `/home/arduino/.config/meowfik/muse.key`. The service environment sets `MEOWFIK_INFERENCE_CONFIG=/home/arduino/.config/meowfik/muse.toml`. Both the key and environment files have mode 0600. The updated binary's provider catalog and checksum were verified on the board. After activation, an authenticated gateway turn using `muse-spark-1.3` returned the requested one-line greeting. This verifies a live hosted inference request; it does not exercise model tool calls or profile fallback.

The gateway listens on `127.0.0.1:7887`. Tailscale Serve proxies its tailnet HTTPS hostname to that listener. Clients need a separate paired credential and the hostname shown by `tailscale serve status`. The laptop's initial DNS failure was resolved by enabling systemd-resolved, linking its stub resolver and reloading NetworkManager/Tailscale. Authenticated HTTPS is available through the board's tailnet hostname. USB forwarding remains an alternative for local CLI access.

```sh
adb -s BOARD_SERIAL forward tcp:17887 tcp:7887
MEOWFIK_URL=http://127.0.0.1:17887 \
  MEOWFIK_TOKEN_FILE=/path/to/operator.token meowfik threads
```

On the board, inspect the service with `systemctl status meowfik` and `journalctl -u meowfik`. Pair additional devices locally using `MEOWFIK_HOME=/home/arduino/.local/share/meowfik meowfik pair --role operator --out /private/device.token`. Transfer credentials privately.

Tailscale is already enrolled on the board. Connect the iPhone or another client to the same tailnet using the Tailscale app. On the board, use `tailscale status` and `tailscale ip -4` to check connectivity; `tailscale serve status` shows the private HTTPS gateway address. For a fresh enrollment, run `sudo tailscale up` on the board and complete its login flow, then configure `sudo tailscale serve --bg --https=443 http://127.0.0.1:7887`. Do not use Funnel. Tailscale access and Meowfik's paired operator credential are both required. The gateway currently exposes REST and WebSocket endpoints; its root address is not a web dashboard or API-key form. Use the CLI/TUI until an app client is available.

The physical-board test verified native execution, FTS5, authenticated REST and WebSocket worker communication, approval before a laptop file creation, a confirmed file receipt, thread memory after a service restart and an online SQLite backup. The installed binary matched the ARM64 build checksum. After a recall request, gateway RSS was 12,272 KiB. This initial memory measurement preceded hosted inference. A live Muse greeting was subsequently verified; model tool execution and the 24-hour soak test remain pending. The browser worker belongs on the laptop. Node was absent from the board at installation.

A subsequent physical-board reboot completed after a longer USB re-enumeration interval. The service started automatically with zero service restarts, Tailscale Serve retained its configuration, and the saved thread memory was recalled successfully.

The [model picker](models.md) discovers the connected provider catalog when opened. Use `/model`, search for `ember`, and press Enter to select an available chat model.

The deployed discovery update was verified through authenticated Tailscale HTTPS: the live Muse catalog returned both Ember versions, a terminal-session test opened F4, filtered `muse-ember-1.1`, and selected it. A subsequent hosted request returned the requested `Ember is online.` greeting. Media-only catalog entries remained unavailable for chat, and the board binary checksum matched the ARM64 build. The main thread's existing selection was preserved; the live test used an isolated thread.
