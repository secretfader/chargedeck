//! Track an Ovonic X1 Ultra over Bluetooth.
//!
//! The charger has a Bluetooth module and a phone app, and the protocol
//! between them is published nowhere: no vendor document, no third party
//! description of this model's wire format. So this binary is built to find
//! that protocol out and then to use it, in that order, and the commands sit
//! in the order the work happens:
//!
//! ```text
//! chargedeck scan                      what is in range
//! chargedeck gatt                      what the charger exposes
//! chargedeck capture captures/a.txt    record a charge, bytes and all
//! chargedeck analyze captures/a.txt    what do those bytes mean
//! chargedeck watch                     use what we now know
//! ```
//!
//! No extra hardware. The Bluetooth radio in a Mac or a Raspberry Pi is the
//! central, so there is nothing to plug in and nothing to flash. A sniffer
//! dongle would only earn a place here if the phone app's own traffic had to
//! be watched from outside.
//!
//! Every reading produced by a guessed field map says so on the line it is
//! printed on. On a protocol this provisional, output that does not admit what
//! it is becomes a remembered fact within a week.

mod args;
mod history;
mod report;
mod serve;
mod snapshot;
mod stamp;

use std::process::ExitCode;
use std::time::{Duration, Instant};

use chargedeck_ble::capture::{Capture, Direction, Event};
use chargedeck_ble::{short, HostLink, Link, Target, Uuid};
use chargedeck_history::Ledger;
use chargedeck_x1::analyze::{analyse, group};
use chargedeck_x1::frame::{guess_checksum, guess_framing};
use chargedeck_x1::ovonic::{self, Reassembler};
use chargedeck_x1::telemetry;

use args::{Command, Options};

/// How long to wait on one notification before going round the loop again.
///
/// Short, so that the elapsed time check and Ctrl-C both stay responsive on a
/// charger that has nothing to say.
const SLICE: Duration = Duration::from_millis(250);

/// How many times to try a reading before calling the pass a failure.
///
/// Three. A single scan right after a disconnect finds the charger perhaps a
/// third of the time: the host stack's cached view of what is in range goes
/// stale the moment a link drops, and the charger itself takes a moment to
/// start advertising again. One attempt per minute therefore reports a
/// charger that is sitting right there as unreachable, which is worse than
/// useless because the widget dims and claims the reading is stale.
const PASS_ATTEMPTS: u32 = 3;

/// How long to wait before trying again within one pass.
const BETWEEN_ATTEMPTS: Duration = Duration::from_secs(3);

/// How often to poll while holding the link open.
///
/// Holding the link is not enough on its own: the charger hangs up on a
/// connection that goes quiet. A held session polled once every twenty
/// seconds was gone by the second poll, every time, which looked like the
/// hold failing and was really the charger dropping us. `watch` never hit
/// this because it polls twice a second.
///
/// Three seconds is well inside whatever the real timeout is, and it is
/// cheap: the link is already up, so a poll is two short writes and their
/// replies.
const HOLD_POLL: Duration = Duration::from_secs(3);

/// How many passes must fail in a row before the failure is published.
///
/// Three, so roughly three minutes of silence. Below that a miss is almost
/// always the host stack losing sight of a charger that is sitting right
/// there, and replacing a good reading with an error over it makes the widget
/// blink to "no reading" and back. The last good reading simply stays put
/// instead, ageing on its own timestamp, which is what the widget's staleness
/// badge is for. Past this many the charger really is unreachable and saying
/// so is the honest answer.
const FAILURES_BEFORE_REPORTING: u32 = 3;

/// How long a reading may take to finish once the agent is asked to stop.
///
/// Long enough to finish connecting and reading, so that the link is closed
/// properly. A scan that is finding nothing is cut off instead, because it
/// holds no link and there is nothing to be tidy about.
const STOP_GRACE: Duration = Duration::from_secs(8);

/// How long to wait for an answer to each handshake frame.
///
/// The password reply came back in 300 ms and system information in 130 ms,
/// so this is generous. It is a budget rather than a delay: the loop moves on
/// as soon as the charger goes quiet again.
const HANDSHAKE_WAIT: Duration = Duration::from_millis(900);

/// How long between status requests.
///
/// One channel per tick, so a dual charger sees each channel every 1.2
/// seconds. The app polls at about this rate and the charger keeps up with it
/// comfortably.
const POLL_EVERY: Duration = Duration::from_millis(600);

/// How long to listen after a `poke`, for a reply.
const POKE_LISTEN: Duration = Duration::from_secs(5);

/// How long to listen between two frames of a `poke`.
///
/// Long enough for a password frame to be answered and acted on, short enough
/// that a charger which wants a prompt poll still gets one.
const BETWEEN_FRAMES: Duration = Duration::from_millis(600);

/// How long to listen after each candidate during a `probe`.
///
/// Short, because 500 candidates at a second each is most of ten minutes and
/// a charger that answers at all answers promptly. A reply that takes longer
/// than this will still be seen, just attributed to the next candidate, which
/// the report makes obvious rather than hiding.
const PROBE_LISTEN: Duration = Duration::from_millis(350);

/// How long to wait for a reply to a read during `gatt`.
const READ_TIMEOUT: Duration = Duration::from_secs(3);

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    if matches!(std::env::args().nth(1).as_deref(), Some("-V" | "--version")) {
        println!("chargedeck {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let options = match args::parse(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(message) => {
            if message.is_empty() {
                print!("{}", args::USAGE);
                return ExitCode::SUCCESS;
            }
            eprintln!("chargedeck: {message}");
            eprintln!();
            eprint!("{}", args::USAGE);
            return ExitCode::FAILURE;
        }
    };

    match run(options).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("chargedeck: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Do what was asked.
async fn run(options: Options) -> Result<(), String> {
    match &options.command {
        Command::Scan => scan(&options).await,
        Command::Gatt => gatt(&options).await,
        Command::Watch => listen(&options, None).await,
        Command::Capture { path, note } => {
            listen(&options, Some((path.clone(), note.clone()))).await
        }
        Command::Analyze { path } => analyze(path),
        Command::Replay { path, live } => replay(&options, path, *live).await,
        Command::Snapshot { out } => snapshot_once(&options, out.as_deref()).await,
        Command::Agent { out } => agent(&options, out).await,
        Command::Probe { sweep, capture } => probe(&options, *sweep, capture.as_deref()).await,
        Command::Poke { frames, to } => poke(&options, frames, to.as_deref()).await,
        Command::History { limit, pack } => {
            history::show_sessions(&record(&options)?, *limit, pack.as_deref());
            Ok(())
        }
        Command::Settings {
            volume,
            chime,
            force,
        } => charger_settings(&options, *volume, *chime, *force).await,
        Command::Packs => {
            history::show_packs(&record(&options)?);
            Ok(())
        }
        Command::Pack { change } => amend(&options, change),
        Command::Bind { serial, channel } if serial.is_empty() => {
            let mut ledger = record(&options)?;
            let dropped = ledger.forget_waiting().map_err(|error| error.to_string())?;
            println!("Threw away {dropped} waiting scan(s).");
            let _ = channel;
            Ok(())
        }
        Command::Bind { serial, channel } => {
            let mut ledger = record(&options)?;
            let what = ledger
                .scan(serial, *channel, stamp::unix_now())
                .map_err(|error| error.to_string())?;
            report::scanned(&ledger, &what);
            refresh_metrics(&options, &ledger);
            Ok(())
        }
        Command::Forget { session } => {
            let mut ledger = record(&options)?;
            let gone = ledger
                .session(session)
                .map(|held| format!("{} on channel {}", held.kind, held.channel));
            ledger.forget(session).map_err(|error| error.to_string())?;
            println!(
                "Removed {session}{}.",
                gone.map(|what| format!(" ({what})")).unwrap_or_default()
            );
            refresh_metrics(&options, &ledger);
            Ok(())
        }
        Command::Compact { keep_traces_days } => compact(&options, *keep_traces_days),
    }
}

/// Read the charger's settings, and change one if asked.
///
/// Reads first, always. The charger takes its settings as one block of
/// twenty two bytes with no way to send a single field, so changing the
/// buzzer means handing back the input voltage limit, the safety timer and
/// the safety capacity alongside it. Those come from the charger moments
/// earlier and go back untouched; nothing here is ever composed from
/// defaults, because a default is a guess and these are limits on a machine
/// charging lithium.
async fn charger_settings(
    options: &Options,
    volume: Option<ovonic::Volume>,
    chime: Option<ovonic::Chime>,
    force: bool,
) -> Result<(), String> {
    let mut session = snapshot::Session::open(options).await?;
    let outcome = settings_exchange(&mut session, volume, chime, force).await;
    session.close().await;
    outcome
}

/// The part that talks, with the link already open.
async fn settings_exchange(
    session: &mut snapshot::Session,
    volume: Option<ovonic::Volume>,
    chime: Option<ovonic::Chime>,
    force: bool,
) -> Result<(), String> {
    let before = ask_settings(session).await?;
    report::settings(&before);

    let mut after = before.clone();
    if let Some(volume) = volume {
        after.volume = volume;
    }
    if let Some(chime) = chime {
        after.chime = chime;
    }
    if after == before {
        if volume.is_some() || chime.is_some() {
            println!();
            println!("Already set that way. Nothing sent.");
        }
        return Ok(());
    }

    // Writing settings to a charger that is mid programme is not something to
    // do casually, whatever the field being changed is called.
    if !force {
        let busy: Vec<String> = session
            .poll()
            .await?
            .channels
            .iter()
            // Working means a programme is actually running. A channel that
            // has finished is not working, and refusing to change a setting
            // because a charge completed would block the exact moment
            // somebody reaches for the thing that is beeping at them.
            .filter(|channel| {
                matches!(
                    channel.activity,
                    telemetry::Activity::Charging
                        | telemetry::Activity::Discharging
                        | telemetry::Activity::Balancing
                        | telemetry::Activity::Storage
                )
            })
            .map(|channel| format!("{} is {}", channel.label(), channel.activity))
            .collect();
        if !busy.is_empty() {
            return Err(format!(
                "not writing settings while the charger is working ({}). \
                 Wait for it to finish, or pass --force.",
                busy.join(", ")
            ));
        }
    }

    println!();
    println!("Sending the whole block back with that one change.");
    let replies = session
        .ask(&ovonic::write_settings(&after), HANDSHAKE_WAIT)
        .await?;

    // The charger answers with a verdict. Say what it was, because "it did
    // not work" and "it refused with code 3" are different amounts of help
    // to whoever reads this next.
    let verdict = replies
        .iter()
        .find_map(|frame| ovonic::parse_write_reply(frame));
    if let Some(ovonic::WriteOutcome::Refused(code)) = verdict {
        return Err(format!(
            "the charger refused the write with code {code:#04X}. It does this \
             even when handed back the bytes it had just reported, so it is \
             not the values being sent. See X1-22 in docs/unknowns.md."
        ));
    }

    // Read it back rather than trusting the write. The charger does not
    // acknowledge this command in any way that has been identified, so the
    // only honest confirmation is asking again.
    let confirmed = ask_settings(session).await?;
    println!();
    if confirmed == after {
        println!("Confirmed by reading it back:");
        report::settings(&confirmed);
        Ok(())
    } else {
        println!("The charger now reports:");
        report::settings(&confirmed);
        Err("the charger did not take the change".to_string())
    }
}

/// Ask for the settings and wait for the reply.
async fn ask_settings(session: &mut snapshot::Session) -> Result<ovonic::Settings, String> {
    let replies = session.ask(&ovonic::settings(), HANDSHAKE_WAIT).await?;
    replies
        .iter()
        .find_map(|frame| ovonic::parse_settings(frame))
        .ok_or_else(|| {
            format!(
                "the charger answered {} frame(s), none of them a settings reply",
                replies.len()
            )
        })
}

/// Which state file the record sits beside, for a command run by hand.
///
/// These run from a terminal rather than from the app, so the path has to be
/// worked out rather than passed in: whichever state file was named, or the
/// one the installed app uses.
fn state_file(options: &Options) -> String {
    if options.state_file.is_empty() {
        history::default_state_file()
    } else {
        options.state_file.clone()
    }
}

/// Open the long term record for a command that only reads or edits it.
fn record(options: &Options) -> Result<Ledger, String> {
    let at = history::directory(&state_file(options), options.history.as_deref());
    let ledger = Ledger::open(&at).map_err(|error| error.to_string())?;
    for warning in ledger.warnings() {
        eprintln!("history: {warning}");
    }
    Ok(ledger)
}

/// Rewrite the computed figures after the record has been changed by hand.
///
/// Without this, renaming a pack would leave the health view showing the old
/// name until the next charge ended, which looks exactly like the rename
/// having failed.
fn refresh_metrics(options: &Options, ledger: &Ledger) {
    let at = history::metrics_file(&state_file(options));
    match history::metrics_json(ledger) {
        Ok(json) => {
            if let Err(error) = snapshot::write_atomically(&at.to_string_lossy(), &json) {
                eprintln!("history: {error}");
            }
        }
        Err(error) => eprintln!("history: {error}"),
    }
}

/// Change something about a pack, or move a run between packs.
fn amend(options: &Options, change: &args::PackChange) -> Result<(), String> {
    use args::PackChange;

    let mut ledger = record(options)?;
    let report = |outcome: Result<(), chargedeck_history::ledger::Error>| -> Result<(), String> {
        outcome.map_err(|error| error.to_string())
    };

    match change {
        PackChange::Name { id, name } => {
            report(ledger.rename(id, name))?;
            println!("{id} is now called {name}.");
        }
        PackChange::Rate { id, mah } => {
            report(ledger.set_rated(id, *mah))?;
            match mah {
                Some(mah) => {
                    println!("{id} is rated {mah} mAh.");
                    println!("Health is measured against that now, not against the earliest run.");
                }
                None => println!("{id} has no rating. Health falls back to the earliest run."),
            }
        }
        PackChange::Retire { id, retired } => {
            report(ledger.retire(id, *retired))?;
            match retired {
                true => println!(
                    "{id} is out of service. Its history stays; new runs will not go to it."
                ),
                false => println!("{id} is back in service."),
            }
        }
        PackChange::Add {
            chemistry,
            cells,
            name,
        } => {
            let fingerprint = chargedeck_history::Fingerprint::new(chemistry, *cells);
            let id = ledger
                .add_pack(name, fingerprint, stamp::unix_now())
                .map_err(|error| error.to_string())?;
            println!("Added {id}.");
            println!("Runs will not find it on their own: the charger cannot tell two");
            println!("identical packs apart. Use `chargedeck pack move <run> {id}`.");
        }
        PackChange::Move { session, pack } => {
            report(ledger.reassign(session, pack))?;
            println!("{session} now belongs to {pack}.");
        }
    }
    refresh_metrics(options, &ledger);
    Ok(())
}

/// Rewrite the record with one line per run.
fn compact(options: &Options, keep_traces_days: Option<u32>) -> Result<(), String> {
    let mut ledger = record(options)?;
    let cutoff = keep_traces_days.map(|days| stamp::unix_now() - i64::from(days) * 86_400);
    let done = ledger.compact(cutoff).map_err(|error| error.to_string())?;
    println!("{} line(s) became {}.", done.lines_before, done.lines_after);
    if done.traces_pruned > 0 {
        println!(
            "{} run(s) lost their minute by minute detail. Totals and curves kept.",
            done.traces_pruned
        );
    }
    refresh_metrics(options, &ledger);
    Ok(())
}

/// How to pick the device out of a scan, from the options.
fn target(options: &Options) -> Target {
    match (&options.id, &options.name) {
        (Some(id), _) => Target::Id(id.clone()),
        (None, Some(name)) => Target::Name(name.clone()),
        (None, None) => Target::Guess,
    }
}

/// Open the host radio.
pub(crate) async fn radio(options: &Options) -> Result<HostLink, String> {
    let mut link = HostLink::open(options.scan, target(options), options.trace)
        .await
        .map_err(|error| error.to_string())?;
    link.force_no_response(options.no_response);
    Ok(link)
}

/// List what is in range.
async fn scan(options: &Options) -> Result<(), String> {
    println!(
        "Scanning for {:.0} seconds. Nothing is connected to.",
        options.scan.as_secs_f64()
    );
    let link = radio(options).await?;
    let survey = link.scan().await.map_err(|error| error.to_string())?;
    println!();
    report::survey(&survey, options.all);
    Ok(())
}

/// Connect and print everything the charger exposes.
async fn gatt(options: &Options) -> Result<(), String> {
    let mut link = radio(options).await?;
    println!("Looking for {}.", target(options));
    link.connect().await.map_err(|error| error.to_string())?;
    println!(
        "Connected to {}{}.",
        link.name()
            .await
            .unwrap_or_else(|| "an unnamed device".to_string()),
        link.id().map(|id| format!(" ({id})")).unwrap_or_default()
    );

    let characteristics: Vec<_> = link.survey().to_vec();
    report::gatt(&characteristics);

    // Read everything readable. On a charger this is usually where the
    // firmware version, the serial number and the module's own name live, and
    // it is free information: no command has to be guessed to get it.
    let readable: Vec<Uuid> = characteristics
        .iter()
        .filter(|characteristic| characteristic.properties.read)
        .map(|characteristic| characteristic.uuid)
        .collect();
    if !readable.is_empty() {
        println!();
        println!("Reading the {} readable characteristic(s):", readable.len());
        for uuid in readable {
            match tokio::time::timeout(READ_TIMEOUT, link.read(&uuid)).await {
                Ok(Ok(value)) => {
                    let text: String = value
                        .iter()
                        .map(|byte| {
                            if byte.is_ascii_graphic() || *byte == b' ' {
                                *byte as char
                            } else {
                                '.'
                            }
                        })
                        .collect();
                    println!(
                        "    {:<40} {:<32} {text}",
                        short(&uuid),
                        chargedeck_ble::hex(&value)
                    );
                }
                Ok(Err(error)) => println!("    {:<40} refused: {error}", short(&uuid)),
                Err(_) => println!("    {:<40} no answer", short(&uuid)),
            }
        }
    }

    link.disconnect().await.map_err(|error| error.to_string())?;
    Ok(())
}

/// Connect, subscribe to everything, and report what arrives.
///
/// One function for both `watch` and `capture`, because they differ only in
/// whether the bytes are also written to a file. Keeping them together is what
/// stops a capture and a watch disagreeing about what was on the wire.
async fn listen(
    options: &Options,
    recording: Option<(String, Option<String>)>,
) -> Result<(), String> {
    let mut link = radio(options).await?;
    println!("Looking for {}.", target(options));
    link.connect().await.map_err(|error| error.to_string())?;
    // Not a preference and not optional. The charger's module forwards only
    // writes that go without a response; one sent with a response is accepted
    // by the GATT layer and then quietly goes nowhere, which looks exactly
    // like a charger ignoring a correct command.
    link.force_no_response(true);

    let name = link
        .name()
        .await
        .unwrap_or_else(|| "an unnamed device".to_string());
    println!("Connected to {name}.");

    let subscribed = link
        .subscribe_all()
        .await
        .map_err(|error| error.to_string())?;
    if subscribed.is_empty() {
        link.disconnect().await.ok();
        return Err("nothing on this device can notify, so it will never answer".to_string());
    }

    let write_to = chargedeck_ble::capture::parse_uuid("FFF2")?;
    if !link
        .survey()
        .iter()
        .any(|characteristic| characteristic.uuid == write_to)
    {
        link.disconnect().await.ok();
        return Err("this device has no FFF2 to write to, so it is not an X1 Ultra".to_string());
    }

    let mut capture = Capture {
        device: Some(match &recording {
            Some((_, Some(note))) => format!("{name} [{note}]"),
            _ => name.clone(),
        }),
        recorded: Some(stamp::now()),
        events: Vec::new(),
    };

    let started = Instant::now();
    let mut reassembler = Reassembler::new();
    let mut heard = 0usize;
    let mut balance_ports = telemetry::MAX_CELLS;
    let mut channels = telemetry::CHANNELS as u8;

    // The password first, because nothing else is answered until it has been
    // accepted, then system information, because that is what says how many
    // channels there are and how many cells each one reserves room for.
    for (what, frame) in [
        ("the password", ovonic::password()),
        ("system information", ovonic::system_info()),
    ] {
        link.write(&write_to, &frame)
            .await
            .map_err(|error| error.to_string())?;
        if recording.is_some() {
            capture.events.push(Event {
                at: started.elapsed(),
                direction: Direction::ToDevice,
                characteristic: write_to,
                bytes: frame.clone(),
            });
        }

        let until = Instant::now() + HANDSHAKE_WAIT;
        while Instant::now() < until {
            let left = until.saturating_duration_since(Instant::now());
            match link.next(left).await {
                Ok(Some(notification)) => {
                    heard += 1;
                    if recording.is_some() {
                        capture.events.push(Event::pushed(&notification));
                    }
                    for frame in reassembler.push(&notification.value) {
                        if options.raw {
                            report::frame(
                                notification.at,
                                &notification.characteristic,
                                &frame,
                                Some(ovonic::checksum_ok(&frame)),
                            );
                        }
                        if let Some(info) = ovonic::parse_system_info(&frame) {
                            report::system_info(&info);
                            balance_ports =
                                usize::from(info.balance_ports).clamp(1, telemetry::MAX_CELLS);
                            channels = info.channels.clamp(1, telemetry::CHANNELS as u8);
                        }
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    link.disconnect().await.ok();
                    return Err(format!("the link failed during {what}: {error}"));
                }
            }
        }
    }

    if heard == 0 {
        link.disconnect().await.ok();
        return Err(
            "the charger answered neither the password nor the information request, \
                    though it is on the air and connectable"
                .to_string(),
        );
    }

    println!(
        "Polling {channels} channel(s) every {:.1}s, for {:.0}s. Ctrl-C to stop.",
        POLL_EVERY.as_secs_f64(),
        options.seconds.as_secs_f64()
    );
    println!();

    let mut next_poll = Instant::now();
    let mut asking: u8 = 0;
    let outcome = loop {
        if started.elapsed() >= options.seconds {
            break Ok(());
        }

        if Instant::now() >= next_poll {
            let frame = ovonic::status(asking);
            if let Err(error) = link.write(&write_to, &frame).await {
                break Err(error.to_string());
            }
            if recording.is_some() {
                capture.events.push(Event {
                    at: started.elapsed(),
                    direction: Direction::ToDevice,
                    characteristic: write_to,
                    bytes: frame,
                });
            }
            asking = (asking + 1) % channels.max(1);
            next_poll = Instant::now() + POLL_EVERY;
        }

        let pushed = tokio::select! {
            result = link.next(SLICE) => result,
            _ = tokio::signal::ctrl_c() => {
                println!();
                println!("Stopping.");
                break Ok(());
            }
        };

        let notification = match pushed {
            Ok(Some(notification)) => notification,
            Ok(None) => {
                if !link.connected().await {
                    break Err("the charger dropped the link".to_string());
                }
                continue;
            }
            Err(error) => break Err(error.to_string()),
        };

        heard += 1;
        if recording.is_some() {
            capture.events.push(Event::pushed(&notification));
        }

        for frame in reassembler.push(&notification.value) {
            let checked = ovonic::checksum_ok(&frame);
            if options.raw {
                report::frame(
                    notification.at,
                    &notification.characteristic,
                    &frame,
                    Some(checked),
                );
            }
            if !checked {
                println!("  a frame arrived with a bad checksum, ignoring it");
                continue;
            }
            if let Some(info) = ovonic::parse_system_info(&frame) {
                report::system_info(&info);
                continue;
            }
            if let Some(channel) = ovonic::parse_status(&frame, balance_ports) {
                report::reading(&channel, ovonic::parse_input(&frame), notification.at);
            }
        }
    };

    link.disconnect().await.ok();

    println!();
    println!("Heard {heard} notification(s).");
    if reassembler.discarded() > 0 {
        println!(
            "{} byte(s) arrived outside any frame.",
            reassembler.discarded()
        );
    }

    if let Some((path, _)) = recording {
        std::fs::write(&path, capture.render())
            .map_err(|error| format!("could not write {path}: {error}"))?;
        println!();
        println!("Wrote {} event(s) to {path}.", capture.events.len());
    }

    outcome
}

/// Analyse a capture, with no radio involved.
fn analyze(path: &str) -> Result<(), String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("could not read {path}: {error}"))?;
    let capture = Capture::parse(&text).map_err(|error| format!("{path}: {error}"))?;

    let events: Vec<&Event> = capture.from_device().collect();
    if events.is_empty() {
        return Err(format!("{path} holds nothing the charger sent"));
    }

    println!("{path}");
    if let Some(device) = &capture.device {
        println!("  device: {device}");
    }
    if let Some(recorded) = &capture.recorded {
        println!("  recorded: {recorded}");
    }
    let span = events
        .last()
        .map(|event| event.at)
        .unwrap_or(Duration::ZERO);
    println!(
        "  {} event(s) from the charger over {:.1} seconds",
        events.len(),
        span.as_secs_f64()
    );
    let sent = capture
        .events
        .iter()
        .filter(|event| event.direction == Direction::ToDevice)
        .count();
    if sent > 0 {
        println!("  {sent} event(s) were sent to it");
    }

    let payloads: Vec<Vec<u8>> = events.iter().map(|event| event.bytes.clone()).collect();

    println!();
    println!("Framing:");
    let framings = guess_framing(&payloads);
    report::framing(&framings);

    println!();
    println!("Integrity check:");
    report::checksums(&guess_checksum(&payloads));

    // Group on the first byte. Where a sync pattern was found, the message type
    // is the byte after it instead.
    let opcode_at = framings
        .first()
        .map(|guess| guess.framing.sync.len())
        .unwrap_or(0);
    let frames: Vec<(String, Vec<u8>)> = events
        .iter()
        .map(|event| (short(&event.characteristic), event.bytes.clone()))
        .collect();

    println!();
    println!("Message types, commonest first:");
    for shape in group(&frames, Some(opcode_at)) {
        report::analysis(&analyse(&shape));
    }

    println!();
    println!("A finding worth keeping goes in docs/protocol.md, with this capture named.");
    Ok(())
}

/// Run a capture back through the real decoder.
///
/// The same parser the radio drives, fed from a file. This is what makes a
/// decoder change testable without a charger, a pack and a bench, and what
/// turned the stuffed byte bug from a guess into a demonstration.
async fn replay(options: &Options, path: &str, live: bool) -> Result<(), String> {
    let text =
        std::fs::read_to_string(path).map_err(|error| format!("could not read {path}: {error}"))?;
    let capture = Capture::parse(&text).map_err(|error| format!("{path}: {error}"))?;

    println!(
        "Replaying {path}{}.",
        if live { " at the original pace" } else { "" }
    );
    if let Some(device) = &capture.device {
        println!("{device}");
    }

    // A capture can be fed into the record, which is how a charge that
    // happened before any of this existed still counts. The capture carries
    // its own start time, so the runs land where they really happened rather
    // than all at once today.
    let mut ledger = match &options.history {
        Some(at) => {
            println!("Recording what this capture contains into {at}.");
            Some(Ledger::open(at).map_err(|error| error.to_string())?)
        }
        None => None,
    };
    let began = capture
        .recorded
        .as_deref()
        .and_then(stamp::from_rfc3339)
        .unwrap_or_else(stamp::unix_now);
    println!();

    let mut reassembler = Reassembler::new();
    let mut balance_ports = telemetry::MAX_CELLS;
    let mut frames = 0usize;
    let mut bad = 0usize;
    let mut readings = 0usize;
    let mut previous = Duration::ZERO;

    for event in capture
        .events
        .iter()
        .filter(|event| event.direction == Direction::FromDevice)
    {
        if live {
            tokio::time::sleep(event.at.saturating_sub(previous)).await;
        }
        previous = event.at;

        for frame in reassembler.push(&event.bytes) {
            frames += 1;
            let checked = ovonic::checksum_ok(&frame);
            if options.raw {
                report::frame(event.at, &event.characteristic, &frame, Some(checked));
            }
            if !checked {
                bad += 1;
                continue;
            }
            if let Some(info) = ovonic::parse_system_info(&frame) {
                balance_ports = usize::from(info.balance_ports).clamp(1, telemetry::MAX_CELLS);
                report::system_info(&info);
                continue;
            }
            if let Some(channel) = ovonic::parse_status(&frame, balance_ports) {
                readings += 1;
                report::reading(&channel, ovonic::parse_input(&frame), event.at);
                if let Some(ledger) = ledger.as_mut() {
                    let at = began + i64::try_from(event.at.as_secs()).unwrap_or(0);
                    let reading = history::reading(&channel, at);
                    for change in ledger.observe(&reading).map_err(|e| e.to_string())? {
                        if change.phase == chargedeck_history::Phase::Closed {
                            announce(ledger, &change.session);
                        }
                    }
                }
            }
        }
    }

    // The capture ends where it ends, which for a charge still running means
    // the run has to be written off rather than left open forever.
    if let Some(ledger) = ledger.as_mut() {
        let last = began + i64::try_from(previous.as_secs()).unwrap_or(0);
        for change in ledger.tick(last + 86_400).map_err(|e| e.to_string())? {
            announce(ledger, &change.session);
        }
    }

    println!();
    println!("{frames} frame(s), {readings} reading(s), {bad} with a bad checksum.");
    if reassembler.discarded() > 0 {
        println!(
            "{} byte(s) were outside any frame.",
            reassembler.discarded()
        );
    }
    Ok(())
}

/// Take one reading and either print it or write it.
async fn snapshot_once(options: &Options, out: Option<&str>) -> Result<(), String> {
    let outcome = snapshot::sample(options).await;
    let json = match &outcome {
        Ok(sample) => snapshot::to_json(sample, None, &[]),
        // A charger that is switched off is news, not an absence of news. The
        // widget needs to be told, or it goes on showing the last reading with
        // nothing to say how old it is, and a charger that finished looks
        // exactly like a charger that is unplugged.
        Err(error) => snapshot::to_json(&snapshot::Sample::default(), Some(error), &[]),
    };
    match out {
        Some(path) => {
            snapshot::write_atomically(path, &json)?;
            match &outcome {
                Ok(_) => println!("Wrote {path}."),
                Err(error) => println!("Wrote {path}, recording the failure: {error}"),
            }
        }
        None => println!("{json}"),
    }
    // Still an error for the shell, even though the file was written.
    outcome.map(|_| ())
}

/// Keep taking readings, for the desktop widget to read.
///
/// A failed pass is written out as a failure rather than skipped. A widget
/// showing a reading from an hour ago, with nothing to say it is stale, is
/// worse than one that admits it cannot reach the charger: the first looks
/// like a charger sitting idle, which is exactly what a finished charge looks
/// like too.
async fn agent(options: &Options, out: &str) -> Result<(), String> {
    println!(
        "Reading every {:.0}s into {out}, connection mode {:?}. Ctrl-C to stop.",
        options.every.as_secs_f64(),
        options.connect
    );

    // The long term record. Opening it is allowed to fail without taking the
    // agent down: a widget that still shows the charger is worth more than
    // one that refuses to start because a history file is unreadable.
    let record = history::directory(out, options.history.as_deref());
    let metrics_at = history::metrics_file(out);
    let opened = match Ledger::open(&record) {
        Ok(ledger) => {
            for warning in ledger.warnings() {
                eprintln!("history: {warning}");
            }
            println!("Recording charges into {}.", record.display());
            Some(ledger)
        }
        Err(error) => {
            eprintln!("history: not recording, {error}");
            None
        }
    };

    // Shared with the HTTP server, when one is asked for, because a scan
    // arriving from a phone writes to the same record this loop does.
    let ledger: std::sync::Arc<tokio::sync::Mutex<Option<Ledger>>> =
        std::sync::Arc::new(tokio::sync::Mutex::new(opened));

    if let Some(port) = options.serve {
        let token = serve::token(&record)?;
        let serving = std::sync::Arc::new(serve::Serving {
            ledger: std::sync::Arc::clone(&ledger),
            state_file: out.to_string(),
            metrics_file: metrics_at.to_string_lossy().to_string(),
            token,
        });
        // Its own task. A listener that stops accepting must not take the
        // charger down with it, and the reverse matters more: the reading
        // keeps going whatever the network is doing.
        tokio::spawn(async move {
            if let Err(error) = serve::run(port, serving).await {
                eprintln!("serve: {error}");
            }
        });
    }

    let mut passes = 0u64;
    let mut failures = 0u64;
    let mut consecutive = 0u32;
    // The open session, when the mode keeps one. Dropping it is what makes
    // the charger announce a disconnect, so it is held across passes.
    let mut held: Option<snapshot::Session> = None;
    // When the file was last written, as opposed to when the charger was last
    // read. While a link is held those happen at different rates: the charger
    // must be polled often to keep the link, and nothing downstream benefits
    // from the file churning that fast.
    let mut last_write: Option<Instant> = None;
    // What the last written reading said each channel was doing, so that a
    // change can be told from the numbers merely moving.
    let mut last_shape: Option<Vec<(u8, String, bool)>> = None;
    // One listener for the whole run. A fresh one for each wait only hears
    // signals sent during that wait, so a stop that arrived during a reading
    // was lost, and the agent ran on until something killed it.
    let mut stop = std::pin::pin!(stop_requested());
    let mut stopping = false;

    loop {
        let outcome = {
            let mut read = std::pin::pin!(read_once(options, &mut held));
            tokio::select! {
                outcome = &mut read => Some(outcome),
                _ = &mut stop => {
                    stopping = true;
                    tokio::time::timeout(STOP_GRACE, read).await.ok()
                }
            }
        };
        let Some(outcome) = outcome else { break };

        match &outcome {
            Ok(sample) => {
                passes += 1;
                consecutive = 0;

                // Decide whether to keep the link for the next pass. Doing it
                // here, after a reading, is the only moment we know whether
                // anything is actually charging.
                let busy = sample.channels.iter().any(|channel| {
                    channel.activity != chargedeck_x1::Activity::Idle
                        && channel.activity != chargedeck_x1::Activity::Unknown
                });
                let keep = match options.connect {
                    args::Connect::Hold => true,
                    args::Connect::Sample => false,
                    args::Connect::Auto => busy,
                };
                if !keep {
                    if let Some(session) = held.take() {
                        session.close().await;
                    }
                }

                // Feed the record before writing anything out, so the
                // reading and the figures computed from it agree.
                let live = {
                    let mut held = ledger.lock().await;
                    match held.as_mut() {
                        Some(ledger) => record_sample(ledger, sample, &metrics_at),
                        None => Vec::new(),
                    }
                };

                // News goes out at once; numbers wait for the interval.
                //
                // While anything is charging the link is held and polled
                // every few seconds, so a channel starting is known almost
                // immediately. Throttling every write to the sampling
                // interval meant sitting on that for up to a minute, and a
                // pack put on the second channel simply did not appear.
                // The throttle exists to stop the file churning during a
                // steady charge, which it still does: what changes here is
                // that a channel starting, stopping or finishing is not
                // treated as churn.
                let shape = headline(sample);
                let news = last_shape.as_ref() != Some(&shape);
                if news || last_write.is_none_or(|at| at.elapsed() >= options.every) {
                    // Being unable to write is fatal, unlike being unable to
                    // read the charger. Nothing downstream would ever see
                    // anything again, so carrying on would be pretending to
                    // work.
                    snapshot::write_atomically(out, &snapshot::to_json(sample, None, &live))?;
                    last_write = Some(Instant::now());
                    last_shape = Some(shape);
                }
            }
            Err(error) => {
                failures += 1;
                consecutive += 1;
                // A failed pass means the link, if any, is suspect. Drop it so
                // the next pass starts clean rather than retrying down a pipe
                // that has already stopped answering.
                if let Some(session) = held.take() {
                    session.close().await;
                }
                eprintln!(
                    "pass failed after {PASS_ATTEMPTS} attempts ({consecutive} in a row): {error}"
                );
                // A charger that has gone away cannot finish the run it was
                // on. The record closes it after a while rather than leaving
                // it open to swallow whatever happens next.
                if let Some(ledger) = ledger.lock().await.as_mut() {
                    if let Err(error) = ledger.tick(stamp::unix_now()) {
                        eprintln!("history: {error}");
                    }
                }
                if consecutive >= FAILURES_BEFORE_REPORTING {
                    snapshot::write_atomically(
                        out,
                        &snapshot::to_json(&snapshot::Sample::default(), Some(error), &[]),
                    )?;
                } else {
                    // Leave the last good reading in place. It carries its
                    // own timestamp, so it ages into stale by itself if the
                    // charger really has gone away.
                    eprintln!("keeping the last good reading");
                }
            }
        }

        if stopping {
            break;
        }

        // Poll fast enough to keep a held link alive, or wait out the whole
        // interval when there is no link to keep.
        let wait = if held.is_some() {
            HOLD_POLL.min(options.every)
        } else {
            options.every
        };
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = &mut stop => break,
        }
    }

    if let Some(session) = held.take() {
        session.close().await;
    }
    println!();
    println!("Stopping after {passes} good pass(es) and {failures} failure(s).");
    Ok(())
}

/// Wait for either of the signals that mean stop.
///
/// Ctrl-C and SIGTERM both, and the second one is the one that matters. The
/// app that runs this agent stops it with `Process.terminate()`, which sends
/// SIGTERM, and an agent that does not handle it is killed outright with the
/// Bluetooth link still open. The charger takes one connection at a time and
/// holds a dead one until its own timeout expires, so the replacement agent
/// cannot connect for tens of minutes. That is not a tidy shutdown detail: a
/// charge running through that window goes unrecorded, and once the charger
/// finishes it reports `done`, which starts no session, so the whole rest of
/// the charge is lost. Measured at forty four minutes on a real charge.
async fn stop_requested() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            // No handler to be had, so fall back rather than never stopping.
            Err(_) => {
                tokio::signal::ctrl_c().await.ok();
            }
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await.ok();
    }
}

/// What each channel is doing, reduced to what a widget would redraw for.
///
/// The activity and whether a pack is present. Deliberately not the
/// measurements: a current that moved by a milliamp is not news, and treating
/// it as news would defeat the throttle entirely during a charge.
fn headline(sample: &snapshot::Sample) -> Vec<(u8, String, bool)> {
    let mut shape: Vec<(u8, String, bool)> = sample
        .channels
        .iter()
        .map(|channel| {
            (
                channel.index,
                channel.activity.to_string(),
                channel.cells() > 0,
            )
        })
        .collect();
    shape.sort();
    shape
}

/// Put a reading into the record, and get back what it knows about now.
///
/// Returns one entry per channel carrying the pack and the time remaining,
/// which is everything the widget shows that a single frame cannot supply.
/// Failures here are reported and swallowed: the record going wrong is not a
/// reason to stop showing the charger.
fn record_sample(
    ledger: &mut Ledger,
    sample: &snapshot::Sample,
    metrics_at: &std::path::Path,
) -> Vec<snapshot::Live> {
    let at = stamp::unix_now();
    let mut live = Vec::new();
    let mut closed_any = false;

    for channel in &sample.channels {
        let reading = history::reading(channel, at);
        match ledger.observe(&reading) {
            Ok(changes) => {
                closed_any |= changes
                    .iter()
                    .any(|change| change.phase == chargedeck_history::Phase::Closed);
                for change in changes {
                    if change.phase == chargedeck_history::Phase::Closed {
                        announce(ledger, &change.session);
                    }
                }
            }
            Err(error) => eprintln!("history: {error}"),
        }

        let session = ledger.in_progress(channel.index).cloned();
        let pack = session.as_ref().and_then(|session| session.pack.clone());
        let estimate = ledger.eta(channel.index, &reading);
        live.push(snapshot::Live {
            channel: channel.index,
            pack_name: pack
                .as_deref()
                .and_then(|id| ledger.packs().get(id))
                .map(|pack| pack.name.clone()),
            pack,
            session: session.map(|session| session.id),
            eta_s: estimate.map(|eta| eta.seconds),
            eta_basis: estimate.map(|eta| eta.basis.why()),
            eta_measured: estimate.is_some_and(|eta| eta.basis.is_measured()),
        });
    }

    // The computed figures only move when a run ends, so they are rewritten
    // then rather than every minute. A health view reads a file that changes
    // a few times a day, not one that churns.
    if closed_any || !metrics_at.exists() {
        match history::metrics_json(ledger) {
            Ok(json) => {
                if let Err(error) = snapshot::write_atomically(&metrics_at.to_string_lossy(), &json)
                {
                    eprintln!("history: {error}");
                }
            }
            Err(error) => eprintln!("history: {error}"),
        }
    }

    live
}

/// Say on the terminal that a run finished, and what it measured.
fn announce(ledger: &Ledger, session: &chargedeck_history::Session) {
    let name = session
        .pack
        .as_deref()
        .and_then(|id| ledger.packs().get(id))
        .map(|pack| pack.name.clone())
        .unwrap_or_else(|| "an unknown pack".to_string());
    let how = if session.complete {
        "finished"
    } else {
        "stopped early"
    };
    let took = session
        .seconds()
        .map(history::clock)
        .unwrap_or_else(|| "an unknown time".to_string());
    let moved = session
        .charge_mah
        .map(|mah| format!("{mah} mAh"))
        .unwrap_or_else(|| "an unknown amount".to_string());
    println!(
        "Channel {}: {name} {how} after {took}, {moved}.",
        session.channel
    );
    if let Some(capacity) = session.measured_capacity_mah() {
        println!("  That run measures the pack at about {capacity} mAh.");
    }
}

/// One reading, reusing the open session when there is one.
///
/// Retries because a single scan right after a disconnect finds the charger
/// perhaps a third of the time: the host stack's view of what is in range goes
/// stale the moment a link drops, and the charger takes a moment to start
/// advertising again. A held session skips all of that, which is most of the
/// reason holding it is worth doing.
async fn read_once(
    options: &Options,
    held: &mut Option<snapshot::Session>,
) -> Result<snapshot::Sample, String> {
    let mut attempt = 0;
    loop {
        attempt += 1;

        // Ask the stack whether the held link is still up before writing
        // into it. Silence on BLE is ambiguous, and a write into a link that
        // has already gone costs a timeout before it admits it.
        if held.is_some() && !held.as_ref().unwrap().connected().await {
            if let Some(session) = held.take() {
                session.close().await;
            }
        }

        if let Some(session) = held.as_mut() {
            match session.poll().await {
                Ok(sample) => return Ok(sample),
                Err(error) => {
                    // The link we were holding has stopped working. Let it go
                    // and fall through to opening a fresh one.
                    eprintln!("the held link stopped answering: {error}");
                    if let Some(session) = held.take() {
                        session.close().await;
                    }
                }
            }
        }

        match snapshot::Session::open(options).await {
            Ok(mut session) => match session.poll().await {
                Ok(sample) => {
                    *held = Some(session);
                    return Ok(sample);
                }
                Err(error) => {
                    session.close().await;
                    if attempt >= PASS_ATTEMPTS {
                        return Err(error);
                    }
                    eprintln!("attempt {attempt} failed: {error}");
                }
            },
            Err(error) => {
                if attempt >= PASS_ATTEMPTS {
                    return Err(error);
                }
                eprintln!("attempt {attempt} failed: {error}");
            }
        }
        tokio::time::sleep(BETWEEN_ATTEMPTS).await;
    }
}

/// Walk a list of candidate request frames on one connection.
///
/// One connection for the whole list, because connecting is the slow part and
/// a charger that needs a request needs it on the link that is already up. A
/// frame that produces a notification is reported with its own bytes next to
/// the reply, which is the whole finding.
async fn probe(options: &Options, sweep: bool, recording: Option<&str>) -> Result<(), String> {
    let mut candidates = chargedeck_x1::probe::candidates();
    if sweep {
        candidates.extend(chargedeck_x1::probe::zero_f_sweep());
        candidates.extend(chargedeck_x1::probe::byte_sweep());
    }
    if let Some(from) = options.from {
        let before = candidates.len();
        candidates.retain(|candidate| candidate.bytes.contains(&from));
        println!(
            "Starting from {from:#04X}: {} of {before} candidate(s) contain that byte.",
            candidates.len()
        );
    }

    let mut link = radio(options).await?;
    println!("Looking for {}.", target(options));
    link.connect().await.map_err(|error| error.to_string())?;
    let name = link
        .name()
        .await
        .unwrap_or_else(|| "an unnamed device".to_string());

    let writable: Vec<Uuid> = link
        .survey()
        .iter()
        .filter(|characteristic| characteristic.properties.writable())
        .map(|characteristic| characteristic.uuid)
        .collect();
    let Some(destination) = writable.first().copied() else {
        link.disconnect().await.ok();
        return Err(
            "nothing on this device is writable, so it cannot be asked anything".to_string(),
        );
    };

    let subscribed = link
        .subscribe_all()
        .await
        .map_err(|error| error.to_string())?;
    if subscribed.is_empty() {
        link.disconnect().await.ok();
        return Err(
            "nothing on this device can notify, so a reply has nowhere to arrive".to_string(),
        );
    }

    println!(
        "Connected to {name}. Writing to {}, listening on {}.",
        short(&destination),
        subscribed.iter().map(short).collect::<Vec<_>>().join(" ")
    );
    println!(
        "{} candidate(s), {:.0} ms each. Ctrl-C to stop.",
        candidates.len(),
        PROBE_LISTEN.as_secs_f64() * 1000.0
    );
    println!();

    let mut capture = Capture {
        device: Some(format!("{name} [probe]")),
        recorded: Some(stamp::now()),
        events: Vec::new(),
    };
    let mut answered: Vec<(String, Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
    let mut last_accepted: Option<(String, Vec<u8>)> = None;
    let started = Instant::now();

    for candidate in candidates {
        if tokio::time::timeout(Duration::ZERO, tokio::signal::ctrl_c())
            .await
            .is_ok()
        {
            println!("Stopping.");
            break;
        }

        if let Err(error) = link.write(&destination, &candidate.bytes).await {
            // Two very different failures wear the same words here. A charger
            // refusing one frame is a fact about that frame and the sweep
            // should go on. A charger that has dropped the link will refuse
            // everything, and carrying on buries the one line that matters:
            // the last frame it accepted before it went away.
            if !link.connected().await {
                println!("  {:<34} the link is gone", candidate.name);
                println!();
                println!(
                    "The charger dropped the link after {:.1} seconds.",
                    started.elapsed().as_secs_f64()
                );
                match &last_accepted {
                    Some((name, bytes)) => {
                        println!(
                            "The last frame it accepted was {name}: {}.",
                            chargedeck_ble::hex(bytes)
                        );
                        println!(
                            "Whether that frame caused it or the module simply timed out is the"
                        );
                        println!(
                            "next question: rerun with --from to start at that frame, and if the"
                        );
                        println!(
                            "link survives it, the cause was the clock rather than the command."
                        );
                    }
                    None => println!("It accepted nothing at all first."),
                }
                break;
            }
            println!("  {:<34} refused: {error}", candidate.name);
            continue;
        }
        last_accepted = Some((candidate.name.clone(), candidate.bytes.clone()));
        capture.events.push(Event {
            at: started.elapsed(),
            direction: Direction::ToDevice,
            characteristic: destination,
            bytes: candidate.bytes.clone(),
        });

        let mut replies = Vec::new();
        let listen_until = Instant::now() + PROBE_LISTEN;
        while Instant::now() < listen_until {
            match link.next(listen_until - Instant::now()).await {
                Ok(Some(notification)) => {
                    replies.push(notification.value.clone());
                    capture.events.push(Event::pushed(&notification));
                }
                Ok(None) => break,
                Err(error) => {
                    link.disconnect().await.ok();
                    return Err(format!(
                        "the link failed while probing {}: {error}",
                        candidate.name
                    ));
                }
            }
        }

        if replies.is_empty() {
            continue;
        }
        println!(
            "  {:<34} {} -> {} repl{}",
            candidate.name,
            chargedeck_ble::hex(&candidate.bytes),
            replies.len(),
            if replies.len() == 1 { "y" } else { "ies" }
        );
        for reply in &replies {
            println!("      {}", chargedeck_ble::hex(reply));
        }
        answered.push((candidate.name.clone(), candidate.bytes.clone(), replies));
    }

    link.disconnect().await.ok();

    println!();
    if answered.is_empty() {
        println!("Nothing answered.");
        println!();
        println!("Two things that would explain it. The charger may only talk while a program");
        println!("is running, in which case start a charge and use `chargedeck capture`. Or the");
        println!("request is not in this list, in which case --sweep tries 512 more, and the");
        println!("vendor app is the one thing that definitely knows the answer.");
    } else {
        println!("{} candidate(s) got an answer:", answered.len());
        for (name, sent, replies) in &answered {
            println!(
                "  {name}: wrote {}, heard {} repl{}",
                chargedeck_ble::hex(sent),
                replies.len(),
                if replies.len() == 1 { "y" } else { "ies" }
            );
        }
        println!();
        println!("That is the request frame. Record a charge with it in hand and the field");
        println!("map follows: chargedeck capture captures/charge.txt");
    }

    if let Some(path) = recording {
        std::fs::write(path, capture.render())
            .map_err(|error| format!("could not write {path}: {error}"))?;
        println!();
        println!("Wrote {} event(s) to {path}.", capture.events.len());
    }

    Ok(())
}

/// Write bytes to the charger and print whatever it says back.
async fn poke(options: &Options, frames: &[Vec<u8>], to: Option<&str>) -> Result<(), String> {
    let mut link = radio(options).await?;
    println!("Looking for {}.", target(options));
    link.connect().await.map_err(|error| error.to_string())?;

    let writable: Vec<Uuid> = link
        .survey()
        .iter()
        .filter(|characteristic| characteristic.properties.writable())
        .map(|characteristic| characteristic.uuid)
        .collect();

    let destination = match to {
        Some(wanted) => {
            let wanted = chargedeck_ble::capture::parse_uuid(wanted)?;
            if !writable.contains(&wanted) {
                link.disconnect().await.ok();
                return Err(format!(
                    "{} is not writable on this device. Writable: {}",
                    short(&wanted),
                    if writable.is_empty() {
                        "nothing".to_string()
                    } else {
                        writable.iter().map(short).collect::<Vec<_>>().join(" ")
                    }
                ));
            }
            wanted
        }
        None => match writable.as_slice() {
            [only] => *only,
            [] => {
                link.disconnect().await.ok();
                return Err("nothing on this device is writable".to_string());
            }
            many => {
                link.disconnect().await.ok();
                return Err(format!(
                    "there are {} writable characteristics, so say which with --to: {}",
                    many.len(),
                    many.iter().map(short).collect::<Vec<_>>().join(" ")
                ));
            }
        },
    };

    // Subscribe before writing, or a fast reply is gone before anything is
    // listening for it.
    let subscribed = link
        .subscribe_all()
        .await
        .map_err(|error| error.to_string())?;
    for (index, bytes) in frames.iter().enumerate() {
        println!(
            "Writing {} to {}.",
            chargedeck_ble::hex(bytes),
            short(&destination)
        );
        link.write(&destination, bytes)
            .await
            .map_err(|error| error.to_string())?;

        // Listen between frames rather than only after the last one. A reply
        // to the password frame arrives before the poll goes out, and
        // attributing it to the poll would be the wrong conclusion drawn from
        // the right bytes.
        if index + 1 < frames.len() {
            let until = Instant::now() + BETWEEN_FRAMES;
            while Instant::now() < until {
                match link.next(until - Instant::now()).await {
                    Ok(Some(notification)) => report::frame(
                        notification.at,
                        &notification.characteristic,
                        &notification.value,
                        None,
                    ),
                    Ok(None) => break,
                    Err(error) => return Err(error.to_string()),
                }
            }
        }
    }

    if subscribed.is_empty() {
        println!("Nothing can notify, so there is nothing to listen for.");
        link.disconnect().await.ok();
        return Ok(());
    }

    println!(
        "Listening {:.0} seconds for a reply.",
        POKE_LISTEN.as_secs_f64()
    );
    println!();
    let started = Instant::now();
    let mut replies = 0usize;
    while started.elapsed() < POKE_LISTEN {
        match link.next(SLICE).await {
            Ok(Some(notification)) => {
                replies += 1;
                report::frame(
                    notification.at,
                    &notification.characteristic,
                    &notification.value,
                    None,
                );
            }
            Ok(None) => continue,
            Err(error) => {
                link.disconnect().await.ok();
                return Err(error.to_string());
            }
        }
    }

    link.disconnect().await.ok();
    println!();
    match replies {
        0 => {
            println!("No reply. The write was accepted, which on a characteristic that writes");
            println!("with a response means the charger took the bytes and said nothing, so");
            println!("either the command was wrong or its reply goes somewhere else.");
        }
        count => println!("{count} notification(s) came back."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chargedeck_x1::telemetry::{Activity, Channel, Chemistry};

    fn sample(channels: Vec<Channel>) -> snapshot::Sample {
        snapshot::Sample {
            channels,
            ..snapshot::Sample::default()
        }
    }

    fn charging(index: u8, soc: u8, current: i32) -> Channel {
        Channel {
            index,
            activity: Activity::Charging,
            chemistry: Chemistry::LiHV,
            cells_mv: vec![3_800; 6],
            soc_percent: Some(soc),
            current_ma: Some(current),
            ..Channel::default()
        }
    }

    #[test]
    fn a_channel_starting_is_news() {
        // The case that prompted this: one pack already charging, a second
        // put on, and the widget not showing it for a minute.
        let one = sample(vec![charging(1, 50, 2_000)]);
        let two = sample(vec![charging(1, 50, 2_000), charging(2, 67, 2_500)]);
        assert_ne!(headline(&one), headline(&two));
    }

    #[test]
    fn a_channel_finishing_is_news() {
        let working = sample(vec![charging(1, 99, 400)]);
        let done = sample(vec![Channel {
            activity: Activity::Done,
            ..charging(1, 100, 0)
        }]);
        assert_ne!(headline(&working), headline(&done));
    }

    #[test]
    fn a_pack_coming_off_is_news() {
        let loaded = sample(vec![charging(1, 50, 2_000)]);
        let empty = sample(vec![Channel {
            index: 1,
            activity: Activity::Idle,
            ..Channel::default()
        }]);
        assert_ne!(headline(&loaded), headline(&empty));
    }

    #[test]
    fn the_numbers_moving_during_a_charge_is_not_news() {
        // Otherwise the throttle would be defeated entirely and the file
        // would churn every few seconds for the whole of a charge.
        let early = sample(vec![charging(1, 50, 2_000), charging(2, 67, 2_500)]);
        let later = sample(vec![charging(1, 74, 1_880), charging(2, 91, 900)]);
        assert_eq!(headline(&early), headline(&later));
    }

    #[test]
    fn the_order_channels_answer_in_does_not_matter() {
        // A pass that hears from B before A is the same news as one that
        // does not, and must not be reported as a change.
        let forwards = sample(vec![charging(1, 50, 2_000), charging(2, 67, 2_500)]);
        let backwards = sample(vec![charging(2, 67, 2_500), charging(1, 50, 2_000)]);
        assert_eq!(headline(&forwards), headline(&backwards));
    }
}
