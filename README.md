# UU Game Booster for GL-Link

**Status (2026-11-30):** built, and checked in the screen lab against a stand-in for the
package. Not yet on a router with the real plugin.

| Part | Where | Checked |
|---|---|---|
| The extension | this repository (470 KB, aarch64 and armv7; carried by GL-Link) | its tests; over stdio against a fake gllinkd; in the lab through gllinkd's API |
| The host | nothing new: `uci` and `services` as OpenClash uses them | — |
| The apps and the router's screen | nothing new: drawn from what it declares | not yet looked at with it |
| The lab | `lab/`, installed by GL-Link's `tools/screen-lab/stack.sh` | the lab |

NetEase's UU Game Booster (网易UU加速器) has a router plugin: consoles and PCs behind the router
get UU's routes for their games, and you pair the router to your UU account from the UU app on
your phone. This extension shows the plugin in GL-Link (whether it's running, its version, and
the traffic it's boosting) and turns it on and off where it can.

**It never installs, updates or removes the plugin.** Like OpenClash, the plugin changes the
router's firewall and routing, and NetEase's plugin updates itself. Installing it is the owner's
call, made the way UU or their firmware offers.

## The plugin on OpenWrt

It reaches a router one of two ways, and they leave different things behind:

| | The `uugamebooster` package | NetEase's installer |
|---|---|---|
| From | ImmortalWrt's [`net/uugamebooster`](https://github.com/immortalwrt/packages) (also in [LEDE's feed](https://github.com/coolsnowwolf/packages/tree/master/net/uugamebooster)); LuCI page `luci-app-uugamebooster` | The UU app's "install the router plugin": `install.sh openwrt <arch>` from `uurouter.gdl.netease.com` |
| Version read | 14.6.24 in the feed's Makefile; NetEase's API had 14.12.2 on 2026-11-28 | The latest, which it keeps up to date |
| Program | `/usr/bin/uugamebooster` (NetEase's `uuplugin`, renamed) with `/usr/share/uugamebooster/uu.conf` | `/tmp/uu/uuplugin` with `/tmp/uu/uu.conf`, unpacked at each boot from `/usr/sbin/uu/uu.tar.gz` |
| Started by | procd: `/etc/init.d/uugamebooster`, only while uci `uugamebooster.config.enabled` is `1`; it hands `tun163`'s firewall rules to fw4 | `/usr/sbin/uu/uuplugin_monitor.sh`, from `/etc/rc.d/S99uuplugin`; it checks every minute and restarts or updates the plugin |
| Turned off by | `enabled` 0 and `/etc/init.d/uugamebooster stop` | Nothing short of uninstalling: the monitor restarts it |
| Depends on | `kmod-tun` | `kmod-tun` (on the router already, for the tunnel) |

Both run the same program: `uu.conf` says its version (`version=v14.12.2`), it writes
`/var/run/uuplugin.pid`, and what it boosts goes through `tun163`. Pairing with the UU app and
choosing which device to boost happen between the plugin and NetEase's servers (protobuf
messages, no local API), so GL-Link can't see or change those.

**On GL's firmware:** GL's package feed doesn't carry `uugamebooster` (checked for the Mudi 7's
feed, `sdx72_v1.2/rg650v`, on 2026-11-28), so a GL router gets the plugin from NetEase's
installer, which UU's app offers for "OpenWrt". The Mudi's firmware (4.10.3) has nothing of
UU's of its own.

## What it does

| Entity | Kind | What | Through |
|---|---|---|---|
| `uubooster/running` | switch | On or off; "Starting…" / "Stopping…" until the process is up or gone. Off asks first: "Games lose UU's boost until it's back on." Only the package's can be switched | uci `uugamebooster.config.enabled`, then the init script's `start` / `stop`. A start that fails puts `enabled` back to 0 |
| `uubooster/down`, `uubooster/up` | reading, history | Boosted traffic, bytes per second; 0 while running with nothing to boost | `tun163`'s counters in `/sys/class/net`: out of the tunnel is download, into it upload |
| `uubooster/version` | reading | The plugin's version | `version=` in the `uu.conf` its process was started with, else the package's |
| `uubooster/installed_by` | reading | "uugamebooster package" or "UU's installer" | which of the two is there |
| `uubooster/restart` | button | Restart it, the usual cure when a game won't connect through it. Asks first. The package's only | the init script's `restart` |

**The card:** the switch and the boosted traffic, as a sparkline.

**Status line:** "Running · v14.12.2", "Off", "Starting…", "Restarting…", then "Restarted." or
why it failed, for 15 s. Installed by NetEase's script and not running: it says the monitor
restarts it by itself, and to reinstall from the UU app if it stays off. Running while the
package's `enabled` is 0 (started by hand): it says it won't start again.

**Not installed:** "UU Game Booster isn't installed on this router", no entities, and it looks
again every minute.

**Languages (1.1.0):** its names, confirmations, status line and refusals follow the app's
language: English, Simplified and Traditional Chinese, Japanese, Spanish and French, from
`locales/<lang>.json` (English text to translation). The status line is sent as `{"key",
"args"}`, so "Running · v%@" is worded whole. Host API 2: it needs gllinkd 0.59.0 or later.

**Permissions:** `uci = ["uugamebooster"]`, `services = ["uugamebooster"]`. No loopback port,
nothing run as root. A router with only NetEase's installer gets nothing from either (no such
config or service), and the extension says so instead of reaching for it.

**What it reads itself:** `/proc/*/comm` and `cmdline` (to find `uuplugin` or `uugamebooster`
and its `uu.conf`), that `uu.conf`, `/usr/sbin/uu/uuplugin_monitor.sh` (is it there), and
`tun163`'s counters. All of them any user may read; the host doesn't confine an extension's
reads today. If gllinkd later runs extensions in `ujail` (an open check in GL-Link's
`docs/openclash.md`), these become a permission or a gllinkd call.

## Checked

- **Its tests:** finding the process by either install (and the lowest pid, not a child), the
  version from `uu.conf`, the tunnel's counters, the status line in each case.
- **Over stdio** against a fake gllinkd: `initialize`, what it declares, on, an unknown control
  refused; the calls it makes are only `router.uci.show/set` on `uugamebooster` and
  `router.service` on `uugamebooster`.
- **In the lab** (GL-Link's `tools/screen-lab/stack.sh`, OpenWrt 23.05 arm64; the uci config, the init
  script and `uu.conf` as the package installs them, and a stand-in process): installed through
  `POST /v1/ext`; Off → on (Starting…, then Running · v14.12.2, the restart button available) →
  Restart (Restarting…, Restarted.) → off, with uci following; a start whose init script fails
  (its exit shown, `enabled` back to 0); gllinkd refusing a string for the switch and a set on a
  reading. The VM's BusyBox `ip` can make neither a tun nor a dummy, so the boosted traffic read
  0 there: the counters are checked by the tests alone.

## Not yet

- **The real plugin, on a router.** Install it on the Mudi 7 with NetEase's script (the GL way),
  then check: the process is `uuplugin` and the extension finds it as `glx-uubooster`; `/proc`
  isn't mounted `hidepid`; `/tmp/uu/uu.conf` is readable by others; `tun163` appears and its
  counters move while a console is boosted; the readings with a game running.
- **The package on a router** that has it (ImmortalWrt, or `opkg install` of the feed's `.ipk`):
  that `/etc/init.d/uugamebooster start` returns non-zero when it can't start.
- The app's pages and the router's screen, with it.
- **Switching NetEase's install on and off.** It needs a stop that the monitor won't undo:
  something root runs, which is `run`, and NetEase's scripts aren't fit to be listed (they're
  replaced by its updates). Possibly a small init script of GL-Link's own, if it's wanted.
- **Installing the plugin from GL-Link.** NetEase's installer fetches and runs scripts over
  plain HTTP as root; the app shouldn't do that for you without a better story than that.

## Building

```sh
cargo test
scripts/bundle.sh     # dist/app.gllink.uubooster.tar.gz and its .sha256, both router CPUs
```

`scripts/bundle.sh` needs `cargo-zigbuild` and `zig`. The protocol is
[`gllink-router-ext`](https://github.com/D3cWork/gl-link-extensions/tree/main/router);
the guide is [`docs/router-extensions.md`](https://github.com/D3cWork/gl-link-extensions/blob/main/docs/router-extensions.md).

**Releasing:** set the version in `manifest.json` and `Cargo.toml`, tag `vX.Y.Z`; the release
workflow builds and attaches the bundle. GL-Link pins a release by version and SHA-256.

MIT licence.
