# The desktop widget

A real macOS widget, the kind you add from the desktop widget gallery next to
Weather and Calendar. It shows what your charger is doing without you opening
anything.

```sh
cd widget
xcodegen generate
xcodebuild -project Chargedeck.xcodeproj -scheme Chargedeck \
    -configuration Debug -derivedDataPath build -allowProvisioningUpdates build
cp -R build/Build/Products/Debug/Chargedeck.app /Applications/
open /Applications/Chargedeck.app
```

Chargedeck lives in the menu bar, with no Dock icon. Click the bolt to see what
the charger is doing and to change any setting.

If the menu bar is full, which it will be on a laptop with a notch, there are
two other ways in and the icon can be turned off entirely:

- **Click the widget.** It opens `chargedeck://`, which brings up the window.
- **Open Chargedeck from Applications or Spotlight.** Opening it again when it
  is already running shows the window rather than doing nothing.

To put the widget on the desktop: right click the desktop, choose **Edit
Widgets**, find **Chargedeck** in the list, and drag the small or medium size
where you want it. That part is a couple of clicks only you can do, since
nothing can place a widget on your desktop on your behalf.

## The Menu Bar

The icon stays a bare bolt while nothing is happening, and grows a channel and
a percentage, like `A 43%`, only while something is actually charging. A menu
bar item that shouts during the ninety nine percent of the day when the charger
is idle is one you end up turning off. The channel letter is there because a
bare percentage on a dual charger doesn't say which half it means.

It re-reads the file every ten seconds on SwiftUI's own schedule rather than
waiting to be told the file changed. The file watcher that was supposed to do
the telling never fires in this app, and the symptom was a menu bar frozen on
whatever the charge happened to be when the app launched.

The dropdown shows both channels, the supply voltage, and a switch for the
agent. Settings live under the disclosure triangle:

| Setting | What it does |
| --- | --- |
| Bluetooth | Hold while charging, always connected, or reconnect each reading. |
| Read every | 10 to 300 seconds between readings. Changing it restarts the agent. |
| Name | What you call it, shown in the menu and on the widget. |
| Show an icon in the menu bar | Turn the icon off if the bar is full. |
| Start reading when the app opens | On by default. |
| Open Chargedeck at login | Registers the app as a login item. |
| Agent | Which binary to run. The bundled one by default. |
| Show the state file | Reveals the shared JSON in the Finder. |

Changing the interval or the name restarts the agent for you, after a second's
pause. The pause is deliberate: the old process needs a moment to let go of the
radio, or the new one starts scanning while the previous connection is still
tearing down and just fails to find anything.

## Why There Are Three Pieces

A widget can't talk to your charger. WidgetKit wakes an extension up, gives it
a moment to draw, and puts it away again, so it can't hold a Bluetooth link and
it can't sit waiting the second or so the charger takes to answer. Something
longer lived has to own the radio.

So the work splits three ways, and each piece does the thing it's actually good
at:

| Piece | Job |
| --- | --- |
| `chargedeck agent` | Owns the Bluetooth link. Reads the charger once a minute, writes JSON. |
| `Chargedeck.app` | Runs the agent, and nudges the widget whenever the JSON changes. |
| `ChargedeckWidget` | Reads that JSON and draws it. Nothing else. |

They meet in an App Group container, which is the only directory both a
sandboxed widget extension and an ordinary process can see:

```
~/Library/Group Containers/9V73723QAP.com.secretfader.chargedeck/state.json
```

## Three Decisions Worth Knowing About

**The agent holds the link while something is charging, and lets go when
nothing is.** That's the default, and it's a compromise between two real
costs. The charger takes one Bluetooth connection at a time, so holding on
locks your phone app out. But it also announces every connect and disconnect
on its own screen, so letting go between readings makes the thing on your
bench flash Bluetooth messages all day.

Holding while charging puts the noise where it bothers you least: silent
during a charge, when you're watching the widget anyway, and free for the
phone when the charger is idle. You can pick either extreme in Settings.

Holding the link means polling every three seconds whether or not a reading is
due, because the charger hangs up on a connection that goes quiet. The file is
still only written on your chosen interval.

**The app isn't sandboxed, and that's deliberate.** It has to launch the agent
as a child process so that Bluetooth permission gets attributed to an app with
a window to explain itself in. A sandboxed app can't spawn an executable, and a
launchd job has no way to ask for Bluetooth access at all. The widget extension
is sandboxed, because extensions always are, which is the whole reason the
shared container exists.

**A single missed reading does not blank the widget.** Bluetooth discovery is
unreliable enough that one failed scan says almost nothing about whether the
charger is there: the host stack loses sight of a device that is sitting on the
desk fairly often, especially just after a disconnect. So each pass tries three
times, and a pass that still fails leaves the previous reading alone. Only
after three failed passes in a row, about three minutes, does the agent publish
a failure. Before that the last good reading simply ages on its own timestamp,
which is what the staleness badge is for.

**The JSON file gets replaced, never written in place.** The widget can read at
any moment, including halfway through a write, and half a JSON file is a parse
error. A parse error in a widget isn't an error message, it's a blank rectangle
on your desktop. Writing a temporary file and renaming it over the old one
makes the swap atomic, so a reader gets either the old reading or the new one.

## What It Shows

The small size gives you the channel that's actually doing something: a state
of charge ring, the status, volts and amps, and the cell count with the spread
underneath.

Both channels are drawn identically, side by side, through the same component.
The small size has room for only one, so it shows whichever is busy and falls
back to channel A, but it draws that channel exactly as the medium size does.

**Name** is yours and purely cosmetic. There's nothing to configure about
finding the charger: the agent scans, ranks whatever it sees by how well the
name matches and then by signal strength, and takes the best one. Ranking
rather than taking the first match matters, because scan results arrive in
whatever order the Bluetooth stack felt like, so with two chargers in the room
the first match changes between runs and the best one does not.

Nothing is ever drawn as zero when the charger said it didn't know. A channel
with no pack on it has no percentage, and showing that as 0% would claim a flat
pack that isn't there, so it shows `--` instead. If the reading goes stale, more
than three minutes old, the whole thing dims and a clock badge appears. A
charger that finished and a charger that's unreachable both look like a charger
sitting idle, and the widget should never let those two be confused.

Status has a colour, but it never has only a colour. Every state shows an icon
and the word as well.

## If Something's Wrong

**The widget says "No reading".** The agent hasn't written anything yet. Open
the app and check it says `agent running`.

**macOS asks for Bluetooth the first time.** Say yes. If you miss the prompt,
it's System Settings, Privacy and Security, Bluetooth.

**The agent can't find the charger.** Check `chargedeck scan` from a terminal
first. If the phone app is connected, the charger won't accept a second
connection, so close it.

**The widget doesn't appear in the gallery.** The app has to have been launched
at least once from `/Applications`.
