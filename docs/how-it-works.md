# How It Works

## Where Things Stand

Working. The charger streams live telemetry to the terminal:

```text
[ 179.608]  in 27.41 V 51 W
  ch A charging  22.896 V  6S  2.00 A  45 W  139 mAh  4:22  27.0 C  41%  LiHV
    cells 3.820 3.815 3.810 3.808 3.830 3.813  spread 22 mV
    resistance 15.1 15.7 13.6 14.6 18.7 13.6 mOhm
    target 4.255 V at 2.00 A
```

The protocol came out of the vendor's own Android app and then got confirmed
against the charger. [docs/protocol.md](protocol.md) has the whole thing,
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

What's left is the stuff you can only learn at the bench: the rest of the
chemistry codes, the status codes for discharging, storage and balancing, and
whether the charger ever says which input it's running from. Those are in
[docs/unknowns.md](unknowns.md).

## How It's Put Together

- **`crates/ble`** is the GATT boundary: connect, list, subscribe, write, wait,
  backed by CoreBluetooth on a Mac and BlueZ on a Pi. It also owns the capture
  file format.
- **`crates/x1`** is sans-IO. It opens no radio and reads no clock. `ovonic` is
  the protocol, `telemetry` is the output shape, and `frame` and `analyze` are
  the tools that worked the protocol out, kept because the job isn't quite
  finished.
- **`crates/history`** is sans-IO too, apart from one file. It turns a stream
  of readings into charge sessions, decides which pack a session belongs to,
  and reduces months of them to capacity, cycles and a time estimate.
- **`crates/cli`** is the `chargedeck` binary and everything it prints.
- **`widget/`** is the menu bar app, the desktop widget, and an iPhone
  companion that's still early.
- **`packaging/pi/`** is the service and installer in the Raspberry Pi download,
  which `make pi` builds.
- **`site/`** is the project's web page, one file with no build step.

The version lives in `Cargo.toml` and nowhere else, so a release is one number
to change.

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

## The Desktop Widget

A real macOS widget, added from the desktop gallery like Weather or Calendar.
See [widget/README.md](../widget/README.md).

```sh
make install
```

A widget can't hold a Bluetooth link, so the work splits three ways: the Rust
`chargedeck agent` owns the radio and writes JSON once a minute, a small Swift
app runs the agent and nudges the widget when that JSON changes, and the widget
extension does nothing but draw it. They meet in an App Group container.

Chargedeck itself lives in the menu bar, no Dock icon and no window: click the
bolt for the current state and for every setting. The agent disconnects between
readings on purpose, so your phone app can still reach the charger in the gaps.

The widget shows the glance: state of charge, volts, amps, elapsed, and an
estimate of what is left. Behind it, Battery Health opens a window with the
capacity, resistance and balance of a pack plotted over its whole life.

## Tests

```sh
make check
```

No hardware needed. The ones worth knowing about are pinned to
frames the charger actually sent, rather than to my reading of the decompiled
app, and several exist because they caught real bugs: a frame one byte longer
than its length claimed, a power field read as a current that printed 0.04 A
against a 2 amp charge, and a cell block detector that preferred the misread of
a run to the run itself.

The record has its own set, and they are written as the awkward cases rather
than as the happy path, because the happy path was never the problem: a link
that drops mid charge, a process killed and restarted mid charge, a pack pulled
off and put straight back on, a laptop that slept for six hours in the middle
of a charge, and a top up too short to say anything about capacity.

## Next

More chargers. `crates/ble` and `crates/history` know very little about Ovonic,
so a new one is mostly a new decoder, and `capture` and `analyze` are the tools
for writing it. If you've got a charger with Bluetooth and some patience, a
capture from it is the most useful thing you can send.

On the X1 Ultra, two captures would close most of what is still open, and both are a few minutes
at the bench.

A discharge run names the status codes for discharging, storage and balancing,
and settles what `dischargeCurrent` is counted in (X1-15, X1-16).

The same charge taken twice, once on the AC supply and once on XT60 DC, diffed
against each other, finds the byte that says which input is in use (X1-19).
`connectionMethod` has already been ruled out.

```sh
chargedeck capture captures/09-discharge.txt --seconds 900 \
    --note "6S LiHV discharging at 1 A on the left channel"
```

Beyond that the record gets better on its own: every charge measures the pack
again, and the time estimates stop guessing after the second complete charge of
each pack.
