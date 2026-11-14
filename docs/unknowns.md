# Unknowns

Every unverified assumption about this charger, its Bluetooth module and its
protocol. An entry leaves this file when a capture or a command output settles
it, and the finding moves to `protocol.md` with its evidence.

Written in the same spirit as Slate's unknowns log: an assumption that is not
written down gets remembered as a fact.

## Open

**X1-14. What do the rest of the chemistry codes mean?**
Only 1 is confirmed, as LiHV, from a pack whose target voltage of 4.255 V a
cell agrees. The decoder maps 0 and 2 to 6 onto the app's Battery Type list in
order, which is still a guess, and an unrecognised code is kept as a number.
What would settle it: set each chemistry on the charger in turn and read the
byte.

**X1-15. What do the rest of the operating status codes mean?**
0 is idle, 1 is charging and 3 is done, all three confirmed, the last by
catching a 6S pack as it finished at 100 percent. Discharge, storage, balance and
the finished state are unknown, and the app treats codes around 53 and 57 to 65
specially, which suggests the error codes live up there. What would settle it:
run a discharge and a storage program, and let a charge finish.

**X1-19. Does the charger report whether it is running on AC or on DC?**
Asked for, and not found yet. Everything checked so far says no field in the
status frame carries it. `connectionMethod` at offset 17 looked like the
obvious candidate and is not: it is per channel, it reads 1 idle and 0 while
charging, and the app only ever passes it back when starting a task, so it
describes how the battery is connected rather than how the charger is fed. The
app shows no AC or DC indicator anywhere and its strings contain none.

The `0x46` settings reply, seen for the first time in
`captures/08-settings-and-unknown-commands.txt`, has unexplained bytes and is
the best remaining candidate because it is charger wide rather than per
channel:

```
A5 20 11 17 46 01 01 02 01 47 44 31 30 30 30 20 03 58 1B 20 1C 0A 7F 3F 42 0F 00 CA 03
                           \___ ASCII "GD1000 " ___/ \____ unexplained ____/
```

What would settle it: one `0x46` reply and one `0x43` status frame taken on
the AC supply, and the same two taken with the charger fed from a battery
through the XT60, then diffed. A byte that changes between the two and nothing
else is the answer. Both captures take a minute and the diff is mechanical.

Worth knowing either way: input voltage is a usable proxy but not a reliable
one. On AC it is a regulated rail that sat at 27.41 to 27.46 V across hours,
varying by about 50 mV. A battery through the XT60 reads its own voltage,
which sags under load and falls as it drains. A 7S pack near 27 V would
nonetheless be indistinguishable from the AC rail on voltage alone, which is
why this wants a real flag rather than a guess.


## Settled

**X1-22. Why does the charger refuse `0x47`?** It answers
`A5 20 11 02 47 03 ...`, where the payload byte `03` is a refusal: the
password reply uses `01` for accepted, so this is the same slot carrying a
different verdict. The refusal is not about the contents. Writing back the
exact twenty two bytes the charger had just reported, with nothing changed at
all, is refused identically, so it is the charger's state and not the payload.

The state at the time was channel A holding a finished charge, reporting
`done` with the pack still on it, and channel B idle. The vendor app's own
settings screen sends nothing but `0x46` and `0x47`, with no unlock or mode
command before either, so there is no missing step to copy.

Ruled out so far:

- **A channel holding a finished task.** Tried with the pack removed and both
  channels reading `idle`. Refused identically.
- **The payload.** Writing back the exact bytes the charger had just reported
  is refused the same way.
- **A missing unlock.** The vendor app's settings screen sends `0x46` and
  `0x47` and nothing else.
- **The frame being too long for one write.** At 29 bytes this is the first
  frame longer than the 20 a default ATT MTU carries, which looked promising.
  It is not that: the charger parses the single write well enough to reply
  `47 03`, so it received the whole thing. Splitting it across two writes got
  no reply at all, which is worse.

What would settle it: change the completion sound from the phone app or the
charger's own screen while the agent is stopped, then read `0x46` before and
after. That shows the value the firmware actually expects, and whether the
vendor app can write these at all or only reads them.

**X1-20. What is in the `0x46` reply?** All of it, now. Eleven fields in
twenty two bytes, and `0x47` writes them back. The field map is in
`protocol.md`; the two traps are that the buzzer counts from one so silent is
`1`, and that `completeSound` is stored one higher than the value it means.
Settled 2026-11-14 from the vendor app, version 1.0.5, and pinned by a round
trip test against the captured reply. `0x4D` and `0x4E` are still unidentified.

**Where the app actually comes from.** Not the download centre, which has
nothing. The QR code on the vendor's poster resolves to
`grepow-ips.com:9898/Home/DownLoadIndex?guidchar=...`, whose page asks
`/Home/GetGrpOutAppDetailData` for a JSON record naming the file under
`/Content/OutApp/`. That also settles the doubt recorded below: the Play
listing `com.grepow.ovonic` is this app and not some other product's.

**X1-21. Why did nothing on the main queue ever run in the app?** Because the
app was spinning at a hundred per cent of one core and its run loop never got
a turn. The menu bar item was declared as
`MenuBarExtra(isInserted: $agent.showMenuBarIcon)`, where that property was an
`@Published` on the shared controller whose `didSet` wrote to `UserDefaults`.
`isInserted` is a two way binding and SwiftUI writes to it. Each write
published a change, which invalidated the scene, which reconfigured the menu
bar item, which wrote the binding again.

A `sample` of the process showed the loop plainly, running synchronously
inside `applicationWillFinishLaunching`:

```
MenuBarExtraController.updateConfiguration
  ViewGraphRootValueUpdater.invalidateProperties
    MenuBarExtraHost.requestUpdate(after:)
      Update.dispatchActions
        MenuBarExtraController.updateButton
          -[NSStatusBarButton setImage:]
```

That one defect accounts for every symptom filed separately against it: the
`DispatchSource` file watcher never firing, `Timer.scheduledTimer` never
ticking, `DispatchSourceTimer` never ticking, `Process.terminationHandler`
never being called, `applicationDidFinishLaunching` never arriving, and
clicking the widget never opening a window. None of them were broken. The run
loop simply never ran, so nothing the system schedules could happen, and the
app burned a core continuously while looking idle.

The fix is to back the flag with `@AppStorage`, which SwiftUI may write to
without side effects. Settled 2026-11-13 by `sample`, and confirmed by the
process dropping from 100% to 0.0% CPU.

With the run loop running, supervising the agent works and is now done: a
timer notices an agent that has died and starts it again, which was the thing
abandoned as impossible while this bug was live. Verified by killing the agent
and watching it come back within five seconds.

A second busy loop was closed at the same time, before it could be hit: a
`FileHandle.readabilityHandler` left in place after the far end closes is
called again immediately and forever. It now clears itself on end of file.

**X1-9. Is there an authentication step?** No. The app adds the charger with no
password or PIN, and writes are accepted on a fresh connection with no
preamble. Settled 2026-11-11.

**X1-10. Does it advertise a service UUID?** No. The advertisement carries
manufacturer data and a name and no services, so it has to be found by name.
Settled by `chargedeck scan`, 2026-11-11.

**X1-1. What request makes it answer?** Command `0x43` with a channel byte,
but only after command `0x40` with the ASCII payload `GREPOW`, and only when
the write goes without a response. All three had to be right at once, which is
why no amount of sweeping found it: a correct command written with a response
is accepted and ignored, and so is a correct command sent before the password.
Settled 2026-11-12, see `protocol.md`.

**X1-3. Is the module a transparent serial bridge?** Yes. The app's own UUID
table names FFF0 "BLE SPP Service", FFF1 "BLE SPP Notify Characteristic" and
FFF2 "BLE SPP Write Characteristic". Settled 2026-11-12.

**X1-5. Does it accept a second connection?** Not tested, but no longer on the
critical path now that the protocol is known.

**X1-6. How many cells does a status frame reserve?** Six, and the charger says
so itself: `maxBalancePortCount` in the `0x42` reply reads 6. The status frame
reserves that many cell voltages and that many resistances. Settled
2026-11-12.

**X1-7. Which channel is which?** A status frame covers one channel and carries
its number at offset 5. `channelCount` in the `0x42` reply reads 2. Settled
2026-11-12, except for which one the front panel calls A, which is X1-17.

**X1-8. Is cell resistance pushed or asked for?** It is in every status frame,
at a fixed offset after the cell voltages, so it comes with the ordinary poll.
Settled 2026-11-12.

**X1-11. Does it push anything while idle, unprompted?** No. 70 seconds
subscribed with nothing written produced nothing, and the link stayed up
throughout. Settled by `captures/04-idle-70s.txt`, 2026-11-11.

**X1-2. Does it only report while a program is running?** No, and this one was
a wrong theory worth recording. Ovonic's own promotional screenshot shows the
app reading Input Voltage 27.7 V and Temperature 26 degrees from a charger
whose status is `Idle`. Those are live measurements on an idle charger, so a
request exists that gets an answer without any program running. Settled
2026-11-12. Consequence: the request frame is the only blocker, and putting a
pack on charge is no longer on the critical path.

**X1-17. Which channel is which on the front panel?** The left socket is
`passageway` 0, which this code calls channel A. Confirmed 2026-11-12 by
charging a 6S pack in the left socket and watching passageway 0 report six
cells while passageway 1 stayed idle. Settled.

**X1-18. Does the charger ever stuff an A5 in a reply?** Yes, and it was a
live bug rather than a theoretical one. Predicted that a cell at 3749 mV,
`0x0EA5`, would trigger it, and that is exactly what happened: seven frames out
of 227 in the 6S charging capture carried a stuffed byte, and every one was
dropped as a failed checksum. The reassembler now unstuffs, and that capture
replays clean. Settled 2026-11-12.

**X1-12. Does command `0x4F` drop the link?** No. On its own it is accepted and
the link survives. Settled by `chargedeck poke 0F044F62`, 2026-11-11.

## Not this charger

Notes on the vendor's own downloads, so nobody spends an evening twice.

The Ovonic download centre has no app on it. "App Download", "Software
Download" and "Other Downloads" are not links at all, they are filter tabs for
a category that was never filled in:

```html
<div class="download-item app"><a download="" href="#">App Download</a></div>
<div class="download-item software"><a download="" href="#">Software Download</a></div>
<div class="download-item others"><a download="" href="#">Other Downloads</a></div>
```

Every real entry on that page is a firmware `.rar`, `.zip` or `.exe`, or a
manual `.pdf`, on Shopify's CDN, Dropbox or Google Drive. Checked on
2026-11-12: the download page markup, the full page sitemaps of both
`us.ovonicshop.com` and `www.ampow.com`, the X1 Ultra and X2 Pro product pages,
`grepow.com/page/download.html`, and a web search for an Ovonic charger APK.
Nothing.

There is an `OVONIC` app on Google Play under `com.grepow.ovonic`, but its
listing describes a car jump starter and a battery health monitor, so it is
probably a different product's app. Worth 30 seconds to confirm from the phone
that already has the charger's app on it, since the installed package name
settles it outright.

The route that does work is pulling the APK off an Android device that already
has the app: `adb shell pm list packages`, then `pm path`, then `adb pull`.
That gives the real shipping APK, with no question about whether some mirror
repackaged it.

The published X1 Ultra firmware V1.0.4 is a 54 MB Windows `.exe`, not a raw
image. It is a statically linked Qt application with charting code in it, so it
is the USB monitoring and flashing tool rather than the charger's firmware. Its
strings contain no `FFF1`, no `FFF2` and nothing Bluetooth related, which fits:
it talks over USB. The charger's own protocol handling is presumably in an
image embedded somewhere inside it, which is a large reverse engineering job
and a poor trade against reading the phone app instead.
