<div align="center">

# ⚡ Chargedeck

**Your charger knows more about your batteries than it tells you.**

![Raspberry Pi](https://img.shields.io/badge/Raspberry_Pi-arm64_%7C_armv7-c51a4a)
![macOS 14+](https://img.shields.io/badge/macOS-14%2B-444444)
![License: GPL v3+](https://img.shields.io/badge/license-GPLv3%2B-0b7a4b)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/reading-dark.png">
  <img src="docs/images/reading-light.png" width="720" alt="A 6S LiHV pack charging at 22.896 volts and 2 amps, 41% full, with all six cells between 3.808 and 3.830 volts">
</picture><br><br>

<sub>A real reading, four minutes into a charge. The cells are 22 mV apart, and the bars are zoomed in to show it.</sub>

[🍓 Raspberry Pi](#-on-a-raspberry-pi) · [💻 Mac](#-on-a-mac) · [📒 The Record](#-the-record) · [🔌 Add a Charger](#-add-your-charger)

</div>

You've got a drawer full of packs, and you know at least one of them is getting
tired. Which one? Chargedeck listens to your charger over Bluetooth and writes
down every charge, so that when a pack starts to sag you've got the history to
see it coming.

It supports the **Ovonic X1 Ultra** out of the box, with other chargers on the
way. It uses the Bluetooth radio your Mac or Pi already has, so there's nothing
else to buy.

<table>
<tr>
<td width="33%" valign="top">

### 🔋 Every Cell

Voltage and internal resistance for each cell, live while the pack charges.

</td>
<td width="33%" valign="top">

### 📈 Every Pack

Real capacity, cycles and wear, worked out again as you charge.

</td>
<td width="33%" valign="top">

### 🏠 All Yours

The record stays on your own machine. There's no account and no cloud.

</td>
</tr>
</table>

> [!WARNING]
> **Don't leave lithium packs charging unattended.** Chargedeck keeps a record.
> It isn't a safety device, and it's no substitute for being in the room.

## 🍓 On a Raspberry Pi

It's built for a Pi 3, a Zero 2 W, or newer, with Raspberry Pi OS 11 or later.
Run `getconf LONG_BIT` if you're not sure which download you need: `arm64` is
for 64 bit systems and `armv7` is for 32 bit.

```sh
curl -LO https://github.com/secretfader/chargedeck/releases/latest/download/chargedeck-pi-arm64.tar.gz
tar xzf chargedeck-pi-arm64.tar.gz
cd chargedeck-pi-arm64
sudo ./install.sh
```

That installs the service, starts it, and brings it back after a reboot. Then:

```sh
journalctl -u chargedeck -f                  # what it's doing right now
chargedeck packs                             # your packs and their health
sudo -u chargedeck chargedeck pack rate lihv-6s 1050
```

> [!IMPORTANT]
> The last one runs as the `chargedeck` user on purpose. The service owns the
> record, and a file rewritten by anybody else is one it can't add to.

To upgrade, download the new one and run `install.sh` again. To remove it, run
`sudo ./install.sh --uninstall`, which leaves your record where it is.

> [!TIP]
> The charger takes one Bluetooth connection at a time, so pick one machine to
> do the recording. A Pi and a Mac both reaching for it will keep getting in
> each other's way.

## 💻 On a Mac

The Mac app builds from source for now. You'll need macOS 14, Xcode, Rust, and
`brew install xcodegen`.

```sh
make install     # build everything, install the app, launch it
make watch       # or just watch the charger in the terminal
make             # list every target
```

`make install` puts Chargedeck in your menu bar. To put the widget on the
desktop: right click the desktop, choose Edit Widgets, find Chargedeck, and
drag the size you want.

<details>
<summary><b>Building it under your own Apple developer account</b></summary>

The app is signed, and the signing details in this repository are mine. To
build it under your own Apple developer account, swap the team `9V73723QAP` and
the `com.secretfader` prefix for yours in every file this lists. The app, the
widget and the agent find each other through that name, so they have to agree:

```sh
git grep -l -e 9V73723QAP -e com.secretfader
```

</details>

The command line tool needs none of that. `make cli` builds it with nothing but
Rust.

## 📒 The Record

Every run is kept: what went in, how long it took, how far apart the cells
finished, what the internal resistance was. From that come the things a single
frame can never say.

```
$ chargedeck packs

Tattu R-Line 1050  (lihv-6s)
  6S LiHV, 1050 mAh rated
  23 charge(s), 18.4 full cycle(s)
  912 mAh returned on average, typically 41:20
  holds about 978 mAh (93% of the 1050 mAh rating)
  14.8 mohm a cell, from 12.1, rising
```

Capacity is measured rather than assumed: charge put in, divided by the
fraction of the pack it filled, worked out again on every charge. A cycle is
charge moved rather than times plugged in, so twenty top ups from 80% count as
four cycles of wear and not twenty. Time remaining comes from how long past
charges of the same pack actually took from the same point, which is the only
way to include the constant voltage tail, and it says which it is doing:
`from 9 past charges` is not the same claim as `from the climb rate`.

The charger reports no serial number, so which pack is on the clamps is a
guess from chemistry and cell count, and the guess can be corrected. See
[docs/history.md](docs/history.md) for the definitions and the file format.

## ⌨️ The Command Line Tool

```sh
chargedeck watch                     # live telemetry, both channels
chargedeck snapshot                  # one reading, as JSON
chargedeck scan                      # what Bluetooth devices are in range
chargedeck gatt                      # what the charger exposes
chargedeck capture captures/a.txt    # record a session
chargedeck replay captures/a.txt     # decode one back, no radio needed
chargedeck analyze captures/a.txt    # work out what unknown bytes mean
chargedeck poke <hex> --then <hex>   # send raw frames and see the replies

chargedeck packs                     # every pack, its cycles and its health
chargedeck history                   # the runs on record, newest first
chargedeck pack rate lihv-6s 1050    # what the label says the pack holds
chargedeck compact --keep-traces 90  # fold the duplicate lines away
```

`replay` and `analyze` need no radio, so decoder work happens against a capture
file with no battery anywhere near the bench. That is how the byte stuffing bug
was found and proved.

## 🔌 Add Your Charger

The X1 Ultra's protocol wasn't written down anywhere. Chargedeck worked it out
from the vendor's app and a charger on the bench, and the tools that did it are
still in the box:

```sh
chargedeck capture mine.txt    # record what your charger says
chargedeck analyze mine.txt    # find the bytes that look like cell voltages
```

If you've got a charger with Bluetooth and some patience, open an issue with a
capture attached. It's the most useful thing you can send, and it's how the
next charger gets supported.

## 🔍 Go Deeper

| | |
|---|---|
| [How it works](docs/how-it-works.md) | The code, the analysis, the tests, and what's next |
| [The protocol](docs/protocol.md) | Everything the X1 Ultra says over Bluetooth |
| [Open questions](docs/unknowns.md) | What nobody has worked out yet |
| [The record](docs/history.md) | What the numbers mean and how they're stored |
| [The widget](widget/README.md) | The Mac app, its settings, and why it's built that way |

## 📄 License

Chargedeck is free software under the [GNU General Public License](LICENSE),
version 3 or later. Use it, change it, and pass it on. If you share a version
you've changed, share the source for it too, so the next pilot gets the same
deal you did.

Chargedeck is an independent project. It isn't made by or affiliated with
Ovonic.
