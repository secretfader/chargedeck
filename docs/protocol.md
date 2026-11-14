# The Ovonic X1 Ultra over Bluetooth

What is confirmed, and the evidence for it. Nothing goes in this file without a
capture or a command output behind it. Guesses live in `unknowns.md`.

Captures named here are in `captures/`.

## The device

| Fact | Value | Evidence |
| --- | --- | --- |
| Advertised name | `X1 Ultra Ae263` | `chargedeck scan`, 2026-11-11 |
| Signal at a desk away | -50 dBm | the same scan |
| Manufacturer data | company `0x0639`, payload `64 4D 69 6E 65 77 20 54 65 63 68` | the same scan |
| Module vendor | Minew Technologies | `0x0639` is theirs, and the payload after the first byte is ASCII `Minew Tech` |
| Advertised services | none | the same scan: the advertisement carries no service UUID, so the charger has to be found by name |

The suffix `Ae263` looks per unit, so it is probably derived from the module's
address and should not be matched on. `chargedeck` matches on `X1` and
`Ovonic`, case insensitively.

## The GATT table

From `chargedeck gatt --name "X1 Ultra"`:

```
service FFF0
    FFF1    notify
    FFF2    write write-nr
```

Two characteristics, one service, nothing else. No device information service,
so there is no firmware version or serial number to read for free.

`FFF0` with a notify `FFF1` and a writable `FFF2` is the stock arrangement for
a transparent serial bridge, which is what a Minew module in this role usually
is: a write to `FFF2` goes out of the module's UART into the charger's MCU, and
whatever the MCU sends back arrives as a notification on `FFF1`. If that is
what this is, then the bytes on Bluetooth are the same bytes the Windows
monitoring tool exchanges over USB, and either one is a route to the protocol.

## Authentication

There is none. The phone app adds the charger without asking for a password, a
PIN or a code off the label, and writes to `FFF2` are accepted immediately on a
fresh connection with no preamble. Anything that looks like a handshake in a
capture is a protocol step, not a security step.

## What it does without being asked

Nothing.

`captures/04-idle-70s.txt` is a 70 second connection with `FFF1` subscribed and
not one byte written. The charger was idle, with no pack connected, and it
pushed nothing at all. The link stayed up for the whole 70 seconds.

So the charger does not volunteer telemetry on an idle channel. Still open is
whether it volunteers telemetry while a program is running; see `unknowns.md`.

## What it does when written to

It accepts the write and says nothing back.

`captures/02-probe-curated.txt` is 18 candidate request frames across four
protocol families, each followed by 350 ms of listening. Every write was
accepted. Nothing was ever notified.

The frames tried were:

- `0F 04 cmd sum` for `cmd` in 00, 01, 02, 03, 05, 10, F0
- `AA 55 cmd 01 xor` for `cmd` in 00, 01, 02, 03
- Modbus `01 03 0000 000n crc16`, reading 8 and 32 registers
- `FF 01 00 FE`, and ASCII `123456`, from a published protocol for a different
  Bluetooth charger
- `AT\r\n`, in case the module passes text straight through
- `5A A5 01 00 5B`
- a single `00` byte

## The rate limit, and what it tells us

`captures/03-probe-sweep.txt` swept `0F 04 cmd sum` across every command byte.
It accepted 18 curated frames plus commands `0x00` through `0x4F`, which is 98
writes over 40 seconds, and then the peripheral vanished from the stack
entirely. Every later write failed with `Peripheral no longer available`.

Two candidate explanations, and we settled it:

1. Command `0x4F` told it to drop the link. **Ruled out.** `chargedeck poke
   0F044F62` on its own connection was accepted and the link survived the full
   5 second listen afterwards.
2. The rate did it. **Consistent with everything seen.** 98 writes in 40
   seconds is one every 400 ms with no reply expected, and something in the
   path gave up.

The useful conclusion is not about the rate. It is that **the charger parses
what arrives on FFF2.** A device discarding our bytes would have had nothing to
choke on. Something in there is reading those frames, which means the request
we are looking for is a frame this device already knows how to handle.

Practical consequence: a sweep needs to be slower than 400 ms per frame, and it
needs to stop the moment the link goes rather than logging 400 identical
refusals. `chargedeck probe` now does the second part, and `--from` resumes a
sweep where one left off.

## What the app shows, which is what the charger reports

From Ovonic's own "Scan to Download" promotional image, which shows the app
connected to an X1 Ultra. It is marketing art, so treat it as strong evidence
rather than proof, but the values are too specific to be invented: a 27.7 V
input and 26 degrees are what a real screenshot of a bench looks like.

The header reads `OVONIC X1 Ultra`, status `Idle`, with a `Channel A` picker.

| Row | Value shown | What that implies about the wire |
| --- | --- | --- |
| Current | `0.0 A` | one decimal, so deciamps or finer |
| Voltage | `0.0 V` | one decimal in the dial |
| SOC | `0%` | whole percent, 0 to 100 |
| Voltage Difference | `0 mV` | millivolts, computed or sent |
| Task Working Time | `00:00:00` | seconds, rendered as h:mm:ss |
| Temperature | `26°C` | whole degrees, and non zero while idle |
| Function Selection | `Charge` | an enum: charge, discharge, storage, balance |
| Battery Type | `LIHV` | an enum of chemistries |
| Battery Cell Count | `1s` | configured, not measured |
| Target voltage | `4.55 V` | two decimals, so centivolts or millivolts |
| Target current | `2.0 A` | one decimal |
| Input Voltage | `27.7 V` | one decimal, and **non zero while idle** |
| Output Voltage | `0.00 V` | two decimals |
| Output Power | `0 W` | whole watts |

### The important one

**Input Voltage reads 27.7 V and Temperature reads 26 degrees while the status
is `Idle`.** Those are live measurements, not settings, and the charger is not
running a program.

So the charger does answer while idle. An earlier working theory here, that it
might only speak while a program is running, is wrong: the app gets numbers out
of an idle charger, so a request exists that we have not found. That makes the
request frame the only thing standing between this tool and working telemetry,
and it removes "put a pack on charge" from the critical path.

`crates/x1/src/telemetry.rs` now carries every field in that table, and
`analyze` tests for state of charge, watts and cell difference alongside the
quantities it already knew.

## The phone app

| Fact | Value |
| --- | --- |
| Name | OVONIC |
| Publisher | E-MATE DEVELOPMENT CO., LIMITED |
| iOS bundle id | `com.yimeng.ovoinc`, version 1.1.0 |
| iOS description | "Start and stop the charger tasks. Set the charger task parameters. Analyze and diagnose the working condition of the charger." |
| Android | not on Google Play under any `com.yimeng.*` id tried |
| Android distribution | a direct APK from the QR code on Ovonic's promotional art |

The QR code decodes to:

```
http://www.grepow-ips.com:9898/Home/DownLoadIndex?guidchar=4d4e666b-c7ed-4ad9-b0b9-9463fd7975d5
```

That host resolves to `183.62.173.188`, which is China Telecom space in
Guangdong, and it is unreachable from this network. See `unknowns.md`.

Note that `com.grepow.ovonic` on Google Play is **not** this app. Its listing
describes a car jump starter and a battery health monitor.

## The charger hangs up on a quiet link

It drops a connection that stops talking. A held session polled once every
twenty seconds was gone by the second poll, every time, reporting no channels
rather than a disconnect. Polling every three seconds holds it indefinitely,
and `watch` had never run into it because it polls twice a second.

This matters more than it sounds, because the charger announces every connect
and disconnect on its own front panel. An agent that reconnects for each
reading makes the thing on the bench flash Bluetooth messages all day. Holding
the link is silent, but holding it means polling often enough to keep it, not
just holding a handle and hoping.

No pairing or bonding is involved anywhere in this. The charger accepts a
connection from anything, with the password frame as the only gate, and macOS
never prompts to pair.

## The wire format

Solved. Worked out from the vendor's Android app version 1.0.5, then confirmed
against the charger. `captures/05-handshake-and-status.txt` and
`captures/06-watch-idle.txt` are the evidence, and
`crates/x1/src/ovonic.rs` is the implementation, with those exact frames as
test fixtures.

### Framing

```text
A5 <to> <from> <len> <cmd> <payload...> <sum lo> <sum hi>
```

| Part | Value |
| --- | --- |
| Sync | `A5` |
| To, from | `11 20` app to charger, `20 11` charger to app |
| Length | payload length plus one |
| Whole frame on the wire | length byte plus 6 |
| Checksum | 16 bit sum of everything from index 1 up to the checksum, little endian |

Byte stuffing: any `A5` after the first is doubled, **in both directions**. The
charger does it too, which cost a real bug. The vendor's app does not undo it
when reading, and copying that was wrong.

It only bites when a payload byte happens to be `A5`, and a cell sitting at
3749 millivolts is `0x0EA5`, which is a perfectly ordinary cell voltage. In a
three minute capture of a 6S pack charging, seven frames out of 227 carried a
stuffed byte. Every one of them was a frame the decoder threw away as corrupt,
because the length said 73 bytes and the wire held 74, so the checksum landed
on the wrong bytes.

The failure was at least a safe one: a stuffed frame fails its checksum and is
dropped, rather than being parsed one byte out of alignment and reported as
plausible nonsense. That is luck rather than design, and the reassembler now
unstuffs. `captures/07-charging-6s.txt` replays with no bad frames at all.

One edge case worth knowing: an `A5` at the very end of the buffer is
ambiguous, since it is either a stuffed payload byte or the start of the next
frame, and which one cannot be known until the next packet arrives. The
reassembler waits rather than guesses.

A notification boundary is not a frame boundary. The first reply arrived with a
stray `8B` in front of it and a status frame is 73 bytes, so the receiver scans
for `A5 20 11` and reassembles. The app's own code does the same scan.

### Two things that have to be right

**Writes must go without a response.** The app calls
`setWriteType(WRITE_TYPE_NO_RESPONSE)` before every write to FFF2. FFF2
advertises both kinds, and a write with a response is accepted at the GATT
layer and then goes nowhere. This is the single most expensive thing to get
wrong, because the write reports success and the charger stays silent, which is
indistinguishable from a wrong command.

**The password comes first.** The charger answers nothing until it has been
sent command `0x40` with the ASCII payload `GREPOW`. The app logs this as
`发送密码验证指令`, the password verification command. It never asks the owner
for a password because the password is a constant in the binary. Worth saying
plainly: this is not a secret and it protects nothing.

### Commands

| Code | Payload | What it does |
| --- | --- | --- |
| `0x40` | `GREPOW` | Password. Reply payload `01` means accepted. |
| `0x42` | none | System information |
| `0x43` | channel | Running status for one channel |
| `0x44` | channel | Battery parameters |
| `0x45` | channel | Stop the program |
| `0x46` | none | Read settings |
| `0x47` | 22 bytes | Write settings |
| `0x4D`, `0x4E`, `0x4F` | channel | Seen in the app, not yet identified |
| `0x21`, `0x22`, `0x30`, `0x32`, `0x33` | varies | Firmware update |

The handshake, exactly as it worked:

```text
-> A5 11 20 07 40 47 52 45 50 4F 57 4C 02     password
<- A5 20 11 02 40 01 74 00                    accepted
-> A5 11 20 01 42 74 00                       system information
<- A5 20 11 13 42 02 00 03 03 00 01 00 04 02 06 A6 75 30 03 80 3E B8 0B 6A 03
-> A5 11 20 02 43 01 77 00                    status, channel 1
<- 73 bytes
```

### Settings, commands `0x46` and `0x47`

`0x46` with no payload reads them. `0x47` writes the same twenty two bytes
back. There is no way to send one field: changing the buzzer means handing
back the input voltage floor, the safety timer and the safety capacity
alongside it, so anything writing these must read them first and return every
other byte untouched.

Field names are the vendor app's own, from its `DeviceGetSystemInfo` model and
its `sendSetSystemParams` builder. Offsets are from the start of the payload,
little endian.

| Offset | Size | Field | Idle capture |
|---|---|---|---|
| 0 | 1 | `volumeSize`, the buzzer | 1 |
| 1 | 1 | `backLight` | 1 |
| 2 | 1 | `completeSound` **plus one** | 2 |
| 3 | 1 | `currentLanguageIndex` | 1 |
| 4 | 6 | `equipmentName`, ASCII | `GD1000` |
| 10 | 2 | `inputMaximumPower`, watts | 800 |
| 12 | 2 | `inputMinimumVoltage`, millivolts | 7000 |
| 14 | 2 | `securityTaskScheduling`, seconds | 7200 |
| 16 | 1 | `supportLanguageTypes` | 10 |
| 17 | 1 | `terminateTricklePercentage` | 127 |
| 18 | 4 | `securityTaskCapacity`, milliamp hours | 999999 |

Two of these carry traps.

The buzzer counts from one, not nought: `1` is silent, then `2`, `3`, `4` for
low, middle and high. Reading `0` would be a value the app has no name for.

`completeSound` is stored one higher than the value it means. The app writes
`0` for "only sound once" and `1` for "repeatedly ringing", and both go on the
wire one higher. The idle capture holds `2`, which is `1`, which is the
charger ringing until somebody attends to it.

Evidence: `captures/08-settings-and-unknown-commands.txt` for the reply, and
the app's `SettingActivity` and `DeviceGetSystemInfo` for the names. The
decode is pinned by a round trip test that re-encodes the captured reply and
requires it back byte for byte.

### System information, command `0x42`

| Offset | Type | Field | This charger |
| --- | --- | --- | --- |
| 7, 8, 9 | u8 | hardware major, minor, sub | 3.3.0 |
| 10, 11, 12 | u8 | software major, minor, sub | **1.0.4** |
| 13 | u8 | channel count | 2 |
| 14 | u8 | max balance ports | 6 |
| 15..19 | hex | device id | `A6753003` |
| 19..21 | u16 | max current, mA | 16000 |
| 21..23 | u16 | a second limit, units unconfirmed | 3000 |

Software 1.0.4 matches the firmware version the vendor publishes for the X1
Ultra, channel count matches a dual charger and 6 balance ports matches 1S to
6S. Three independent checks that the decode is right.

### Running status, command `0x43`

Offsets from the start of the frame. The app's own field names.

| Offset | Type | Field | Notes |
| --- | --- | --- | --- |
| 5 | u8 | passageway | channel from zero. **0 is the left socket, shown as A** |
| 6 | u8 | currentOperatingStatus | 0 is idle, rest unconfirmed |
| 7..9 | u16 | inputVoltage | millivolts, read 27425 on a 27.4 V supply |
| 9 | u8 | batteryType | chemistry enum |
| 10 | u8 | batteryCellsNumber | `FF` means none |
| 11 | u8 | currentChannelTemperature | whole degrees Celsius |
| 12 | u8 | chargingPercentage | `FF` means none |
| 13, 14, 15 | u8 | task hours, minutes, seconds | `FF` means no program has run |
| 16 | u8 | runningErrorCode | |
| 17 | u8 | connectionMethod | |
| 18..20 | u16 | inputPower | **whole watts**, reads 52 while a channel takes 46 |
| 20..22 | i16 | outputPower | **whole watts**, signed, `FFFF` means none |
| 22..24 | u16 | outputVoltage | millivolts, agrees with the cell sum |
| 24..26 | u16 | taskTargetVoltage | millivolts, read 4255 on LiHV |
| 26..30 | u32 | taskTargetCurrent | milliamps, read 2000 for the app's 2.0 A |
| 30..32 | u16 | completedChargingTimes | |
| 32..36 | u32 | chargingCapacity | **milliamp hours** |
| 36..40 | u32 | **present current, milliamps** | not a timer, see below |
| 40 | u8 | loopMode | |
| 41 | u8 | loopCount | |
| 42 | u8 | loopRestTime | |
| 43..47 | u32 | dischargeCurrent | milliamps assumed |
| 47.. | u16 x n | cellVoltage | millivolts, n is the balance port count |
| 47+2n.. | u16 x n | batteryCellResistance | tenths of a milliohm, `FFFF` means none |

Sentinels matter here. `FF` in a byte and `FFFF` in a word mean "no reading",
not a reading of 255 or 65535, and the decoder returns nothing rather than a
number for those. A charger with no pack on it reports `FF` for cell count,
charge percentage and the whole task clock, and reporting those as zeroes would
put a dead pack on screen that is not there.

### What this looks like running

```text
[   7.471]  in 27.43 V
  ch1 idle  0.000 V  0.00 A  0.0 W  0 mAh  29.0 C  LiPo
    target 4.205 V at 2.00 A
```

### The field the app names wrongly

Offset 36 is the **present charge current in milliamps**. The app's own field
name for it reads like a timer, and following that name is how an earlier
version of this decoder ended up with no current field at all.

The evidence is arithmetic rather than opinion. Across a 171.7 second capture
of a 1050 mAh 6S pack at 2 A:

- Offset 36 sat at about 1994 and jittered by tens either way. A clock does
  not jitter.
- The charge counter at offset 32 went from 41 to 136, a rise of 95. At 1994
  mA, 171.7 seconds is 95.1 mAh.
- The task clock at offsets 13, 14 and 15 went from `0:01:24` to `0:04:16`,
  which is 172 seconds. That is the timer, and it was already accounted for.

So offset 32 is milliamp hours and offset 36 is milliamps, each confirming the
other, with the real clock in a third place.

### One field that reads plausibly and is wrong

Offset 20 is power in watts, not current. It reads 45 on a pack drawing 2 A at
22.7 V, which is 45 watts. An earlier version of this decoder read it as
milliamps and printed `0.04 A` against a 2 amp charge: a number with the right
shape, the right units on screen, and no relationship to reality. There is now
a test pinned to a real charging frame that fails if that mapping slips again.

## Confirmed on a live charge

A 1050 mAh 6S LiHV pack at 2 A, on 2026-11-12, recorded in
`captures/07-charging-6s.txt`:

```text
[   1.928]  in 27.41 V 52 W
  ch A charging  23.091 V  6S  2.01 A  46 W  220 mAh  6:56  25.0 C  46%  LiHV
    cells 3.851 3.850 3.844 3.842 3.858 3.843  spread 16 mV
    resistance 14.9 11.9 14.7 21.5 16.2 15.9 mOhm
    target 4.255 V at 2.00 A
```

Several independent cross checks hold at once in that one line. The six cells
sum to 23.088 V against a reported pack voltage of 23.091 V. The current
matches the 2.00 A the charger was set to. The output power matches volts times
amps. The input power of 52 W against 46 W out is 88 percent, which is what
this class of converter does. The target voltage of 4.255 V a cell is LiHV, and
the chemistry byte says LiHV independently.

### Codes confirmed

| Field | Code | Meaning |
| --- | --- | --- |
| currentOperatingStatus | 0 | idle |
| currentOperatingStatus | 1 | charging |
| currentOperatingStatus | 3 | done, seen at 100 percent as a charge finished |
| batteryType | 1 | LiHV, confirmed by the 4.255 V a cell target alongside it |

The rest of both enums are still guesses and are kept as numbers rather than
named. See `unknowns.md`.
