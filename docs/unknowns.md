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
0 is idle and 1 is charging, both confirmed. Discharge, storage, balance and
the finished state are unknown, and the app treats codes around 53 and 57 to 65
specially, which suggests the error codes live up there. What would settle it:
run a discharge and a storage program, and let a charge finish.

**X1-18. Does the charger ever stuff an A5 in a reply?**
Frames built for sending double any `A5` after the first. Whether the charger
does the same coming back is unknown, and the app does not undo it either way.
It has not bitten yet because the receiver syncs on the three byte sequence
`A5 20 11` rather than on `A5` alone, which is unlikely to occur by chance
inside a payload. What would settle it: a capture containing a cell voltage
whose low byte is `A5`, which is 0x0EA5 or 3749 millivolts, a perfectly
ordinary cell voltage.

## Settled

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
