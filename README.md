# chargedeck

Track an Ovonic X1 Ultra over Bluetooth, from the laptop you already have.

The charger ships with a Bluetooth module and a phone app, and it reports a lot
more than the front panel can show you: per cell voltages, internal resistance
per cell, and a finish alert. None of that is written down anywhere. There's no
protocol document, no vendor API, and no third party description of this
model's wire format, so chargedeck is built to work the protocol out first and
then use it.

No extra hardware. Your Mac's own Bluetooth radio is the central, the same way
`slate-probe` drives a Hero 13 from a laptop. You don't need an ESP32-C3 or a
C5 plugged in. An ESP32 only earns a place here later, if you want a logger
that keeps running after you close the lid, and a sniffer only matters if we
end up needing to watch the phone app's own traffic from outside.

## Getting It Running

```sh
make install     # build everything, install the app, launch it
make watch       # or just watch the charger in the terminal
make check       # format, lint, 77 tests, no hardware needed
make             # list every target
```

`make install` puts Chargedeck in your menu bar. To put the widget on the
desktop: right click the desktop, choose Edit Widgets, find Chargedeck, and
drag the size you want.

The version lives in `Cargo.toml` and nowhere else; the Makefile feeds it to
the app, so a release is one number to change.

## The Command Line Tool

```sh
chargedeck watch                     # live telemetry, both channels
chargedeck snapshot                  # one reading, as JSON
chargedeck scan                      # what Bluetooth devices are in range
chargedeck gatt                      # what the charger exposes
chargedeck capture captures/a.txt    # record a session
chargedeck replay captures/a.txt     # decode one back, no radio needed
chargedeck analyze captures/a.txt    # work out what unknown bytes mean
chargedeck poke <hex> --then <hex>   # send raw frames and see the replies
```

`replay` and `analyze` need no radio, so decoder work happens against a capture
file with no battery anywhere near the bench. That is how the byte stuffing bug
was found and proved.

## Where Things Stand

Working. The charger streams live telemetry to the terminal:

```text
[   7.471]  in 27.43 V
  ch1 idle  0.000 V  0.00 A  0.0 W  0 mAh  29.0 C  LiPo
    target 4.205 V at 2.00 A
```

The protocol came out of the vendor's own Android app and then got confirmed
against the charger. [docs/protocol.md](docs/protocol.md) has the whole thing,
but three facts were doing all the damage, and every one of them fails
silently:

1. **The module is a serial bridge.** The app's own UUID table calls FFF0 "BLE
   SPP Service". Write a framed serial packet to FFF2, read the answer on FFF1.
2. **Writes have to go without a response.** FFF2 advertises both kinds. Write
   with a response and the GATT layer accepts it and the bytes go nowhere. The
   write reports success, so this looks exactly like a charger ignoring a
   correct command.
3. **There's a password.** Nothing is answered until you send command `0x40`
   with the ASCII payload `GREPOW`. The app never asks you for it because it's
   a constant in the binary, which is worth being clear about: that's not
   protecting anything.

All three had to be right at the same time, which is why sweeping 512 command
bytes found nothing. A correct command written the wrong way and a correct
command sent before the password both look identical to a wrong command.

Three things check the decode against facts from outside the capture: the
charger reports software version 1.0.4, matching the firmware the vendor
publishes for this model; it reports 2 channels and 6 balance ports, matching a
dual 1S-6S charger; and it reports a 16000 mA ceiling, matching its rated 16 A.

What's left is the stuff you can only learn with a pack on charge: the
chemistry codes, the operating status codes past "idle", and the units on five
counters that all read zero when nothing's happening. Those are in
[docs/unknowns.md](docs/unknowns.md).

## The Desktop Widget

A real macOS widget, added from the desktop gallery like Weather or Calendar.
See [widget/README.md](widget/README.md).

```sh
cd widget && xcodegen generate
xcodebuild -project Chargedeck.xcodeproj -scheme Chargedeck \
    -configuration Debug -derivedDataPath build -allowProvisioningUpdates build
cp -R build/Build/Products/Debug/Chargedeck.app /Applications/
open /Applications/Chargedeck.app
```

A widget can't hold a Bluetooth link, so the work splits three ways: the Rust
`chargedeck agent` owns the radio and writes JSON once a minute, a small Swift
app runs the agent and nudges the widget when that JSON changes, and the widget
extension does nothing but draw it. They meet in an App Group container.

Chargedeck itself lives in the menu bar, no Dock icon and no window: click the
bolt for the current state and for every setting. The agent disconnects between
readings on purpose, so your phone app can still reach the charger in the gaps.

## How It's Put Together

- **`crates/ble`** is the GATT boundary: connect, list, subscribe, write, wait,
  backed by CoreBluetooth. It also owns the capture file format.
- **`crates/x1`** is sans-IO. It opens no radio and reads no clock. `ovonic` is
  the protocol, `telemetry` is the output shape, and `frame` and `analyze` are
  the tools that worked the protocol out, kept because the job isn't quite
  finished.
- **`crates/cli`** is the `chargedeck` binary and everything it prints.
- **`widget/`** is the menu bar app and the desktop widget.

## How the Analysis Works

A charger is a generous target, because lithium chemistry is narrow and nothing
else on the board looks like it. Two bytes reading between 2.5 and 4.4 volts in
every frame of a long capture are a cell voltage, and six of those in a row are
the balance leads. A counter that never goes backwards and takes the same step
every single time is a clock; a pack voltage climbing under charge also only
goes up, which is exactly why the step has to be regular before `analyze` will
call it elapsed time. That one rule is the difference between a tool you can
trust and a tool that hands you a plausible wrong number.

So `analyze` tests every offset at one, two and four bytes wide, both byte
orders, against what this charger could physically be reporting: 1S to 6S, 16
amps, 700 watts. Then it tells you what moved, what stayed put, and what reads
as something real, with the evidence attached rather than just a verdict.

`watch` will do the same thing live after about sixty frames, so the first time
you put a pack on charge you get cell voltages with no field map at all. Every
number that comes out of a guessed map says so on the line it's printed on. The
whole protocol is provisional right now, and output that doesn't admit what it
is becomes a remembered fact inside a week.

## Tests

```sh
make check
```

77 tests, no hardware needed. The ones worth knowing about are pinned to frames
the charger actually sent, rather than to my reading of the decompiled app, and
several exist because they caught real bugs: a frame one byte longer than its
length claimed, a power field read as a current that printed 0.04 A against a 2
amp charge, and a cell block detector that preferred the misread of a run to the
run itself.

## Next

Put a pack on charge and record it:

```sh
cargo run -p chargedeck-cli -- capture captures/07-charging.txt --seconds 900 \
    --note "4S 1500 LiPo on the left channel, 3A charge"
```

That one capture settles everything still open. Cell voltages and per cell
resistance appear as soon as a pack is connected, the chemistry byte and the
status byte take values other than zero, and the five counters whose units are
still a guess start counting against an app display you can read off your
phone. Watch it live at the same time and the units fall straight out.
