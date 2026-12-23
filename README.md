# ⚡ Chargedeck

Every time you charge a pack, the Ovonic X1 Ultra measures the voltage and
internal resistance of every single cell. Chargedeck listens in over Bluetooth
and writes it all down, so when a 6S pack starts feeling soft two minutes into a
flight, you can go look at its last twenty charges and find out whether it's
really the pack.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/reading-dark.png">
  <img src="docs/images/reading-light.png" width="720" alt="A 6S LiHV pack charging at 22.896 volts and 2 amps, 41% full, with all six cells between 3.808 and 3.830 volts">
</picture>

That's a 1050 mAh 6S LiHV pack on my bench, about four minutes into a 2 amp
charge. Cell 5 is sitting 22 mV above cell 4, which is fine. (The bars are
zoomed way in, or you'd never see it.)

It works with the X1 Ultra out of the box, and other chargers are on the way.

<table>
<tr>
<td width="50%" valign="top">

<img src="https://img.shields.io/badge/Raspberry_Pi-c51a4a?logo=raspberrypi&logoColor=white" alt="Raspberry Pi" height="28">

A little service that starts at boot and records every charge, whether or not
your laptop is anywhere near the bench.

**[Install it on a Pi](#on-a-raspberry-pi)**

</td>
<td width="50%" valign="top">

<img src="https://img.shields.io/badge/Mac-333333?logo=apple&logoColor=white" alt="Mac" height="28">

A menu bar app and a desktop widget, with the time left on the charge and a
chart of how each pack is aging.

**[Build it on a Mac](#on-a-mac)**

</td>
</tr>
</table>

> [!WARNING]
> Please don't leave lithium packs charging unattended. Chargedeck can show you
> that a pack is getting worse, but it can't put out a fire.

## What You Get

After a pack has been through a few charges, it looks like this (these numbers
are an example, yours will be your own):

```
$ chargedeck packs

Tattu R-Line 1050  (lihv-6s)
  6S LiHV, 1050 mAh rated
  23 charge(s), 18.4 full cycle(s)
  912 mAh returned on average, typically 41:20
  holds about 978 mAh (93% of the 1050 mAh rating)
  14.8 mohm a cell, from 12.1, rising
```

The 978 comes from dividing what went in by how much of the pack it filled, and
it gets worked out again as you charge. Cycles are counted by the charge that
went in, so twenty top ups from 80% are four cycles of wear and not twenty.

There's one thing it has to guess at. The charger can't tell one battery from
another, so Chargedeck goes by chemistry and cell count, and if you own four
identical 6S packs you'll have to tell it which is which.
[docs/history.md](docs/history.md) shows you how, and explains where the rest of
the numbers come from.

## On a Raspberry Pi

You'll want a Pi 3, a Zero 2 W, or something newer, running Raspberry Pi OS 11
or later. This is the 64 bit version:

```sh
curl -LO https://github.com/secretfader/chargedeck/releases/latest/download/chargedeck-pi-arm64.tar.gz
tar xzf chargedeck-pi-arm64.tar.gz
cd chargedeck-pi-arm64
sudo ./install.sh
```

If you're on a 32 bit system, change `arm64` to `armv7` all the way through.
(`getconf LONG_BIT` will tell you which one you've got.)

It's running now, and it'll come back by itself after a reboot. Put a pack on
the charger and watch it show up:

```sh
journalctl -u chargedeck -f
```

Once that charge finishes, `chargedeck packs` has something to say. Tell it what
the label claims, and it can tell you how far off the label is:

```sh
sudo -u chargedeck chargedeck pack rate lihv-6s 1050
```

The `sudo -u chargedeck` part matters. The service runs as its own user, and if
you edit the record as root, it can end up locked out of its own files.

Upgrading is the same steps again. `sudo ./install.sh --uninstall` takes it back
off and leaves your record alone.

## On a Mac

For now you'll have to build it yourself, which takes macOS 14, Xcode, Rust, and
`brew install xcodegen`.

One catch before you do: the app is signed with my Apple developer account, and
that won't work on your machine. Swap my team ID (`9V73723QAP`) and the
`com.secretfader` prefix for your own in every file this turns up:

```sh
git grep -l -e 9V73723QAP -e com.secretfader
```

Then:

```sh
make install
```

It shows up as a bolt in your menu bar. For the widget, right click the desktop,
choose Edit Widgets, and look for Chargedeck.

If all you want is the terminal version, skip the signing. `make cli` only needs
Rust, and `make watch` prints the charge as it happens.

The X1 Ultra only talks to one thing at a time, so if you've got a Pi doing the
recording, don't run the Mac app too. They'll fight over the charger.

## Got a Different Charger?

I couldn't find a word from Ovonic about how this one talks. I threw 512
different commands at it and got nothing back, because three things had to be
right at once: which characteristic you write to, writing *without* asking for a
response, and sending a password first. Get any one of them wrong and the charger
just sits there, looking exactly like it would if you'd sent nonsense. The
password turned out to be `GREPOW`, and it was sitting in the vendor's Android
app the whole time.

The tools I used to work that out come with it:

```sh
chargedeck scan                     # is your charger even visible?
chargedeck capture mine.txt         # record whatever it says
chargedeck analyze mine.txt         # look for bytes that act like cell voltages
```

If your charger has Bluetooth, try it, then open an issue and attach the
capture, even if it looks like garbage to you. That's how the next charger gets
in here.

[docs/protocol.md](docs/protocol.md) has everything I know about the X1 Ultra,
[docs/unknowns.md](docs/unknowns.md) has what I still don't, and
[docs/how-it-works.md](docs/how-it-works.md) will walk you through the code.
`chargedeck --help` lists every command.

## License

[GPL, version 3 or later](LICENSE). If you change it and pass it around, share
your source too.

I'm not affiliated with Ovonic. I just own one of their chargers.
