# The record

What the charger says now is one frame. What it says over months is a battery
record, and that is where the questions people actually ask live: how long
will this take, how many cycles has this pack done, how much does it still
hold, is it getting worse.

This file is the definitions. The code is `crates/history`, which is sans IO
apart from `ledger.rs` and so can be read and tested without a charger.

## A session is bounded by the charger's own clock

Every status frame carries how long the current program has been running. A
session is a stretch over which that number only goes forwards.

Nothing else works. Wall clock timing cannot tell a dropped Bluetooth link
from a finished charge, and it cannot tell a restarted agent from a new run.

That start time is matched with a few seconds of slack rather than exactly.
Both clocks tick independently, so the subtraction wobbles by a second, and
demanding an exact match minted a second identity for a run already under
way: one charge was recorded twice, once properly with its whole curve and
once as a two sample stub claiming to have gone from nought to a hundred per
cent, and the pack was credited with both. The slack is far wider than the
jitter and far narrower than any real gap between runs, since a pack cannot
be taken off, reseated and restarted inside it.

The same clock is what makes a run recoverable. A run is identified by its
channel and the moment the charger says it began, so a reading arriving after
a run was wrongly written off derives the very same identity. That is proof
it is the same charge, and the written-off run is taken back rather than a
second one started. A completion arriving late is taken the same way, which
matters because a charge that finishes during an outage reports `done`, and
`done` starts no session: without this the whole second half of such a charge
simply never appears.
The charger has been counting the whole time, so:

- the link dropping for a minute does not split one charge into two,
- the agent being restarted mid charge continues the same session,
- a pack pulled off and put straight back on starts a new one, because the
  charger zeroes its clock even though nothing visible changed.

A session that is interrupted is kept and excluded from every average,
because a charge that was stopped early says nothing about how long a charge
takes or what the pack holds.

Deciding which is which cannot rest on the charger saying `Done`. It holds
that state briefly, a poll can miss it, and an unrecognised status code in
between loses it. On the first real record every single charge came out as
interrupted, including a 2S run from 24 to 99 per cent whose current had
tapered to 286 mA against a programmed 800 mA. That is a finished charge by
any reading, and discarding it cost the best capacity measurement on file.

So a charge also counts as finished if it ended where only a finished charge
can be: at 97 per cent or above, with the current fallen to half the
programmed figure or less. That is the constant voltage tail. A charge
interrupted in its constant current phase cannot imitate it, because the
current is still at the full programmed figure right up to the moment it
stops, which is exactly what the interrupted runs on the same record show.

For the same reason, an unrecognised status code no longer ends a run. The
charger's clock is the authority: while it goes forwards the run is still a
run, whatever the status byte says. The codes seen are recorded on the
session so they can be chased rather than guessed at.

## A run starts when the charger starts, not when it says so

For the first moments of a programme the charger reports it as running while
its own clock still reads zero, no current is flowing, and the state of
charge has not been worked out yet so it comes back as nought. The pack
voltage is real throughout, which is what makes the frame look measured.

Opening a run on one of those is how a top up of a full pack came to be
recorded as a charge from nought to a hundred per cent: thirteen milliamp
hours moved, so the pack was credited with a capacity of thirteen milliamp
hours and a full cycle of wear. A second run, caught one frame earlier, was
recorded as nought to nought over no time at all, and between them they
invented a pack that did not exist.

So a run opens only once the charger has actually begun: either its clock has
moved past zero or current is flowing. A genuine charge from an empty pack
still opens at once, because current flows from the first moment, and a
balance run still opens, because its clock moves even though it shifts almost
no charge.

## A pack is a guess, and says so

The charger reports no serial number. Two 6S LiHV packs are identical on the
wire, so which battery is on the clamps cannot be measured, only guessed.

The rule: chemistry and cell count together are a fingerprint. A run whose
fingerprint matches exactly one known pack belongs to it. A fingerprint
matching several goes to whichever was used most recently, because the common
case is the same pack going back on. A fingerprint matching none creates a
pack.

One more rule does most of the work of telling identical packs apart: a pack
that is on the charger right now, on the other channel, is excluded. One
battery cannot be in two sockets at once. So charging two 6S packs side by
side forces the second channel to conclude it is holding a different battery,
which it is. Without that, both channels land on one pack and its cycle count
carries two batteries' worth of wear. A pack carried from one socket to the
other later is still one pack, because by then nothing is in use.

Charge current is deliberately not part of the fingerprint. The same pack at
2 A one day and 4 A the next is still the same pack; folding the rate into its
identity would double the count and halve every average.

Where the guess is still wrong: two identical packs charged one after the other,
never at the same time, both land on whichever was used last, so one collects
every cycle and the other none. Nothing on the wire can separate those. That is
why `chargedeck pack add` and `chargedeck pack move` exist. The automatic
answer is a default that keeps the record useful with no effort, not a claim
that the charger can tell batteries apart.

## Capacity is measured, not assumed

The charger counts the milliamp hours it puts in and reports state of charge
at both ends. Charge moved, divided by the fraction of the pack it filled, is
the capacity:

```
capacity_mah = charge_mah * 100 / (end_soc - start_soc)
```

Measured afresh on every charge. That number falling over months is the whole
of battery health, and it costs nothing extra to collect.

It is noisy. State of charge is reported to the nearest percent, so a short
top up divides a small number by a small number and produces nonsense. A run
covering fewer than 25 points of charge is refused rather than averaged in,
and what survives is taken as a median over the most recent five so that one
odd run cannot move the answer.

## A cycle is charge moved, not times plugged in

Packs are rated in cycles, and a cycle means the pack's whole capacity passed
through it. Twenty top ups from 80% are four cycles of wear, not twenty.

```
equivalent_cycles = total_charge_mah / capacity_mah
```

Both numbers are reported, because both get asked for. The one that tracks
wear is the equivalent cycle count.

## Health needs a yardstick

Capacity now means nothing without capacity when new. Where the rating on the
label has been entered, that is the yardstick. Where it has not, the earliest
measurement on record stands in, and the display says so: a pack that was
already worn when it arrived reads as healthy against its own first charge.

Setting the rating is one command or one field in the health window, and it is
the single most valuable thing an owner can tell this program.

## Time remaining comes from the pack's own past

Remaining capacity over current looks like the answer and is not. A lithium
charge holds the set current until the pack reaches its ceiling and then
tapers, and the taper can take a quarter of the charge. Every estimate that
assumes the current holds promises a finish it cannot deliver, and promises it
most confidently at the end, where somebody is standing over the bench.

So a finished session keeps a curve of state of charge against the charger's
clock, one pair per percent. The estimate is: find where this run has got to,
look up how long past runs of this pack still had to go from that same point,
take the median. The taper is included because it happened.

Past runs at a different current still count. The old curve is scaled by how
this run's pace compares with that one's at the same point, clamped to a
factor of four. One ratio, not a model of the chemistry, and enough.

Where there is no history, two weaker methods stand in and both say so: this
run's own climb rate, and capacity over current. Each carries a fixed 15%
allowance for the taper, and each reports its basis so a display can be honest
about which it is showing. `from 9 past charges` and `from the climb rate`
deserve different amounts of trust.

## The files

In the App Group container, beside `state.json`:

| File | What it holds |
|---|---|
| `history/sessions.jsonl` | One line per update. Last line per id wins. |
| `history/packs.jsonl` | The same, for packs. |
| `metrics.json` | The computed figures, rewritten when a run ends. |

Append only, because the agent will be killed mid charge by a reboot or a
closed laptop. Rewriting a whole file has a window in which that loses
everything; appending a line has none. The worst a kill can do is leave half a
line, which is skipped on the next read and noted.

`chargedeck compact` folds the duplicates away. With `--keep-traces <days>` it
also drops the minute by minute trace from older runs, which is the bulk of
the file. Totals and curves always survive, so the health figures and the time
estimates are unaffected.

## Commands

```
chargedeck packs                      every pack, its cycles and its health
chargedeck history [--limit n]        the runs, newest first
chargedeck pack name <id> <text>      call a pack something else
chargedeck pack rate <id> <mah>       what the label says it holds
chargedeck pack add <chem> <cells> <name>
                                      a second pack of a shape already known
chargedeck pack move <run> <pack>     correct a run that landed on the wrong one
chargedeck forget <run>               remove a run that should not be there
chargedeck pack retire <id>           out of service, history kept
chargedeck compact [--keep-traces n]  fold the duplicate lines away
```

A capture can also be replayed into the record, which is how a charge that
happened before any of this existed still counts:

```
chargedeck replay captures/07-charging-6s.txt --history <dir>
```
