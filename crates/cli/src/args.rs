//! Command line parsing, by hand.
//!
//! By hand because the whole binary has one job and a handful of switches, and
//! a dependency that generates a parser would be most of the build time for
//! something this small.

use std::time::Duration;

/// How long to scan before giving up, by default.
const DEFAULT_SCAN_SECONDS: u64 = 10;

/// How long to watch for, by default.
const DEFAULT_WATCH_SECONDS: u64 = 120;

/// How long between agent readings, by default.
///
/// A minute. A widget redraws about that often, a charge takes tens of
/// minutes, and every reading costs the phone app a few seconds of not being
/// able to connect. Faster buys nothing a human can see.
const DEFAULT_AGENT_SECONDS: u64 = 60;

/// How many runs `history` prints by default.
const DEFAULT_HISTORY_LIMIT: usize = 20;

/// How many frames to see before trying to infer a field map.
///
/// Sixty, because inference leans on a field having moved, and a charger
/// pushing once or twice a second needs most of a minute before "this pair of
/// bytes is climbing" is a statement about charging rather than about noise.
const DEFAULT_LEARN_AFTER: usize = 60;

/// What the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// List what is in range, without connecting.
    Scan,
    /// Connect and print every service and characteristic.
    Gatt,
    /// Connect, subscribe to everything, and print what arrives.
    Watch,
    /// The same, written to a capture file.
    Capture {
        /// Where to write it.
        path: String,
        /// A note recorded in the header, for what was happening at the bench.
        note: Option<String>,
    },
    /// Analyse a capture offline and report what the fields look like.
    Analyze {
        /// Which capture.
        path: String,
    },
    /// Replay a capture through the decoder.
    Replay {
        /// Which capture.
        path: String,
        /// Wait out the real gaps, rather than going as fast as it can.
        live: bool,
    },
    /// Take one reading and print it as JSON, or write it to a file.
    Snapshot {
        /// Where to write it. Printed to the terminal when left out.
        out: Option<String>,
    },
    /// Keep taking readings on an interval, for the desktop widget to read.
    Agent {
        /// Where to write each reading.
        out: String,
    },
    /// Walk a list of candidate request frames, looking for one it answers.
    Probe {
        /// Also sweep every single byte and every command in the 0F family.
        sweep: bool,
        /// Record everything written and heard to this file.
        capture: Option<String>,
    },
    /// List the runs on record.
    History {
        /// How many to show.
        limit: usize,
        /// Only runs belonging to this pack.
        pack: Option<String>,
    },
    /// Read the charger's own settings, and optionally change one.
    Settings {
        /// How loud the buzzer should be.
        volume: Option<chargedeck_x1::ovonic::Volume>,
        /// What the charger should do when a program finishes.
        chime: Option<chargedeck_x1::ovonic::Chime>,
        /// Write even while a channel is busy.
        force: bool,
    },
    /// List the packs on record and what is known about each.
    Packs,
    /// Change something about a pack, or move a run between packs.
    Pack {
        /// Which change.
        change: PackChange,
    },
    /// Attach a serial scanned off a pack to the run it belongs to.
    Bind {
        /// The serial from the label, or nothing when clearing.
        serial: String,
        /// Which socket, where the scanner knew. Worked out when left out.
        channel: Option<u8>,
    },
    /// Remove a run from the record for good.
    Forget {
        /// Which run.
        session: String,
    },
    /// Rewrite the record with one line per run.
    Compact {
        /// Keep the minute by minute trace of runs this many days old.
        ///
        /// Nothing older keeps one. The totals and the curve always survive,
        /// so the health figures and the time estimates are untouched.
        keep_traces_days: Option<u32>,
    },
    /// Write bytes to a characteristic and print whatever comes back.
    Poke {
        /// The frames to write, in order, in any hex spelling.
        ///
        /// More than one because this charger wants a password frame before
        /// it will answer anything, so a single write can never test a poll.
        frames: Vec<Vec<u8>>,
        /// Which characteristic, or the only writable one if left out.
        to: Option<String>,
    },
}

/// Something to change about the record of packs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackChange {
    /// Call a pack something else.
    Name {
        /// Which pack.
        id: String,
        /// What to call it.
        name: String,
    },
    /// Record the capacity printed on the label.
    Rate {
        /// Which pack.
        id: String,
        /// Milliamp hours, or nothing to clear it.
        mah: Option<u32>,
    },
    /// Take a pack out of service, or put it back.
    Retire {
        /// Which pack.
        id: String,
        /// Whether it is out of service.
        retired: bool,
    },
    /// Add a pack by hand, for a battery identical to one already known.
    Add {
        /// Its chemistry, as the charger spells it.
        chemistry: String,
        /// How many cells.
        cells: u8,
        /// What to call it.
        name: String,
    },
    /// Move a run to a different pack.
    Move {
        /// Which run.
        session: String,
        /// Which pack it really was.
        pack: String,
    },
}

/// How the agent holds the Bluetooth link.
///
/// This is a real trade and there is no right answer for everyone. The
/// charger takes one connection at a time and announces every connect and
/// disconnect on its own screen, so letting go between readings frees the
/// phone app and makes the charger flash messages all day, while holding on
/// is silent and locks the phone out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Connect {
    /// Hold the link while a channel is busy, let go when everything is idle.
    ///
    /// The default, because it puts the noise where it is least annoying.
    /// During a charge, when the readings matter and you are watching the
    /// widget rather than the phone, the link stays up and the charger says
    /// nothing. When nothing is happening it lets go, so the phone app can
    /// connect, and the occasional reconnect is the only time the charger
    /// mentions Bluetooth.
    #[default]
    Auto,
    /// Never let go. Silent, and the phone app can never connect.
    Hold,
    /// Let go after every reading. The phone app is free the most, and the
    /// charger announces a connect and a disconnect every interval.
    Sample,
}

impl Connect {
    /// Parse the spelling used on the command line.
    pub fn parse(text: &str) -> Result<Self, String> {
        match text.to_ascii_lowercase().as_str() {
            "auto" => Ok(Connect::Auto),
            "hold" => Ok(Connect::Hold),
            "sample" => Ok(Connect::Sample),
            other => Err(format!("{other:?} is not auto, hold or sample")),
        }
    }
}

/// A parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// What to do.
    pub command: Command,
    /// How long to scan for.
    pub scan: Duration,
    /// How long to watch for.
    pub seconds: Duration,
    /// Only consider devices whose name contains this.
    pub name: Option<String>,
    /// Connect to this exact device, as `scan` printed its id.
    pub id: Option<String>,
    /// Print every byte in and out.
    pub trace: bool,
    /// Print every device, not just the likely ones.
    pub all: bool,
    /// Print each frame as it arrives, rather than only the decoded summary.
    pub raw: bool,
    /// How many frames to see before inferring a field map. Zero disables it.
    pub learn_after: usize,
    /// With probe, only try candidates containing this byte.
    pub from: Option<u8>,
    /// Write without a response, the way the vendor app does.
    pub no_response: bool,
    /// Seconds between agent readings.
    pub every: Duration,
    /// How the agent should treat the Bluetooth link.
    pub connect: Connect,
    /// Where the long term record lives, when not beside the state file.
    pub history: Option<String>,
    /// Serve the record over HTTP on this port, for a phone to reach.
    pub serve: Option<u16>,
    /// Which state file the history commands should read the record beside.
    pub state_file: String,
}

/// What to print for `--help`.
pub const USAGE: &str = "\
chargedeck: track an Ovonic X1 Ultra over Bluetooth

USAGE:
    chargedeck <command> [options]

COMMANDS:
    scan                  List Bluetooth devices in range. Does not connect.
    gatt                  Connect and print every service and characteristic.
    watch                 Connect, subscribe to everything, print what arrives.
    capture <file>        The same, recorded to a file for later analysis.
    analyze <file>        Work out what the bytes in a capture mean. No radio.
    replay <file>         Run a capture back through the decoder. No radio.
    snapshot [file]       Take one reading as JSON. Prints it if no file given.
    agent --out <file>    Keep reading on an interval, for the desktop widget.
    settings              Read the charger's settings, and change one:
                            --volume off|low|medium|high   the buzzer
                            --chime  once|repeat           when a run ends
                          A charge ending with the chime on repeat is what
                          beeps until somebody comes. Reads first and sends
                          every other setting back untouched.
    probe                 Try candidate request frames until one gets an answer.
    poke <hex> [--to X]   Write bytes to a characteristic and print the reply.
                          Repeat --then <hex> to send more frames in order.

THE RECORD:
    packs                 Every pack, its cycle count and its health.
    history               The runs on record, newest first.
    pack name <id> <text>     Call a pack something else.
    pack rate <id> <mah>      Record the capacity on its label. 0 clears it.
    pack retire <id>          Take a pack out of service.
    pack restore <id>         Put it back.
    pack add <chem> <cells> <name>
                              Add a second pack of a shape already known, so
                              two identical batteries can be told apart.
    pack move <run> <pack>    Say a run belonged to a different pack.
    bind <serial>         Say which pack is on the charger, by its label.
                          --channel A|B when both channels just started.
                          --clear to throw away a scan that has not landed.
    forget <run>          Remove a run from the record for good.
    compact               Rewrite the record with one line per run.

OPTIONS:
    --name <text>         Only consider devices whose name contains this.
    --id <text>           Connect to this device, as scan printed its id.
    --seconds <n>         How long to watch or capture for. Default 120.
    --scan <n>            How long to scan for. Default 10.
    --note <text>         Recorded in a capture header, for bench notes.
    --learn-after <n>     Frames to see before guessing a field map. 0 is off.
    --live                Replay at the original pace.
    --sweep               With probe, also try all 256 commands of each family.
    --from <hex>          With probe, only candidates containing this byte.
    --no-response         Write without a response, as the vendor app does.
    --then <hex>          With poke, another frame to send after the last one.
    --out <file>          Where agent writes its JSON.
    --every <n>           Seconds between agent readings. Default 60.
    --connect <mode>      auto, hold or sample. How to treat the link.
                          auto holds it while charging and lets go when idle.
    --history <dir>       Where the record lives. Beside --out by default.
    --limit <n>           How many runs history prints. Default 20.
    --pack <id>           With history, only this pack's runs.
    --keep-traces <days>  With compact, how much detail to keep.
    --volume <level>      With settings, off, low, medium or high.
    --chime <when>        With settings, once or repeat.
    --force               With settings, write even while a channel is busy.
    --channel <A|B>       With bind, which socket the pack went into.
    --serve <port>        With agent, serve the record for a phone to reach.
                          Needs the token kept beside the record.
    --capture <file>      With probe, record everything written and heard.
    --raw                 Print every frame, not just the decoded summary.
    --all                 With scan, print every device rather than likely ones.
    --trace               Print every byte written and received.
    -h, --help            This text.
    -V, --version         Which version this is.

START HERE:
    chargedeck scan
If the charger does not appear, nothing else will work, and the problem is
either that it is not advertising or that this program cannot use Bluetooth.
On a Mac, allow the terminal in System Settings, Privacy and Security. On a
Raspberry Pi, check `systemctl status bluetooth`.
";

/// Parse the command line.
///
/// Returns the usage text as the error when something is wrong with it, so the
/// caller can print it and exit without deciding how to word anything.
pub fn parse<I: Iterator<Item = String>>(mut args: I) -> Result<Options, String> {
    let verb = args.next().ok_or_else(|| "no command given".to_string())?;
    if verb == "-h" || verb == "--help" || verb == "help" {
        return Err(String::new());
    }

    let rest: Vec<String> = args.collect();
    let mut scan = DEFAULT_SCAN_SECONDS;
    let mut seconds = DEFAULT_WATCH_SECONDS;
    let mut name = None;
    let mut id = None;
    let mut note = None;
    let mut to = None;
    let mut trace = false;
    let mut all = false;
    let mut raw = false;
    let mut live = false;
    let mut sweep = false;
    let mut capture = None;
    let mut from = None;
    let mut no_response = false;
    let mut then: Vec<Vec<u8>> = Vec::new();
    let mut out: Option<String> = None;
    let mut every = DEFAULT_AGENT_SECONDS;
    let mut connect = Connect::default();
    let mut learn_after = DEFAULT_LEARN_AFTER;
    let mut history = None;
    let mut pack: Option<String> = None;
    let mut limit = DEFAULT_HISTORY_LIMIT;
    let mut keep_traces_days = None;
    let mut volume: Option<String> = None;
    let mut chime: Option<String> = None;
    let mut force = false;
    let mut channel: Option<String> = None;
    let mut clear = false;
    let mut serve = None;
    let mut positional: Vec<String> = Vec::new();

    let mut index = 0;
    while index < rest.len() {
        let argument = rest[index].clone();
        let mut value = |what: &str| -> Result<String, String> {
            index += 1;
            rest.get(index)
                .cloned()
                .ok_or_else(|| format!("{what} needs a value"))
        };
        match argument.as_str() {
            "--seconds" => {
                seconds = value("--seconds")?
                    .parse()
                    .map_err(|_| "--seconds wants a number".to_string())?
            }
            "--scan" => {
                scan = value("--scan")?
                    .parse()
                    .map_err(|_| "--scan wants a number".to_string())?
            }
            "--learn-after" => {
                learn_after = value("--learn-after")?
                    .parse()
                    .map_err(|_| "--learn-after wants a number".to_string())?
            }
            "--name" => name = Some(value("--name")?),
            "--id" => id = Some(value("--id")?),
            "--note" => note = Some(value("--note")?),
            "--to" => to = Some(value("--to")?),
            "--trace" => trace = true,
            "--all" => all = true,
            "--raw" => raw = true,
            "--live" => live = true,
            "--sweep" => sweep = true,
            "--no-response" => no_response = true,
            "--out" => out = Some(value("--out")?),
            "--connect" => connect = Connect::parse(&value("--connect")?)?,
            "--every" => {
                every = value("--every")?
                    .parse()
                    .map_err(|_| "--every wants a number of seconds".to_string())?
            }
            "--then" => then.push(chargedeck_ble::unhex(&value("--then")?)?),
            "--from" => {
                let text = value("--from")?;
                let bytes = chargedeck_ble::unhex(&text)?;
                from = match bytes.as_slice() {
                    [byte] => Some(*byte),
                    _ => return Err("--from wants a single byte, such as 4F".to_string()),
                };
            }
            "--capture" => capture = Some(value("--capture")?),
            "--history" => history = Some(value("--history")?),
            "--volume" => volume = Some(value("--volume")?),
            "--chime" => chime = Some(value("--chime")?),
            "--force" => force = true,
            "--channel" => channel = Some(value("--channel")?),
            "--clear" => clear = true,
            "--serve" => {
                serve = Some(
                    value("--serve")?
                        .parse()
                        .map_err(|_| "--serve wants a port number".to_string())?,
                )
            }
            "--pack" => pack = Some(value("--pack")?),
            "--limit" => {
                limit = value("--limit")?
                    .parse()
                    .map_err(|_| "--limit wants a number".to_string())?
            }
            "--keep-traces" => {
                keep_traces_days = Some(
                    value("--keep-traces")?
                        .parse()
                        .map_err(|_| "--keep-traces wants a number of days".to_string())?,
                )
            }
            "-h" | "--help" => return Err(String::new()),
            other if other.starts_with('-') => return Err(format!("{other} is not an option")),
            other => positional.push(other.to_string()),
        }
        index += 1;
    }

    let file = |what: &str| -> Result<String, String> {
        positional
            .first()
            .cloned()
            .ok_or_else(|| format!("{what} needs a file"))
    };

    let command = match verb.as_str() {
        "scan" => Command::Scan,
        "gatt" => Command::Gatt,
        "watch" => Command::Watch,
        "capture" => Command::Capture {
            path: file("capture")?,
            note,
        },
        "analyze" | "analyse" => Command::Analyze {
            path: file("analyze")?,
        },
        "replay" => Command::Replay {
            path: file("replay")?,
            live,
        },
        "snapshot" => Command::Snapshot {
            out: out.clone().or_else(|| positional.first().cloned()),
        },
        "agent" => Command::Agent {
            out: out
                .clone()
                .or_else(|| positional.first().cloned())
                .ok_or_else(|| "agent needs --out <file>".to_string())?,
        },
        "probe" => Command::Probe { sweep, capture },
        "poke" => {
            let hex = positional.join(" ");
            if hex.is_empty() {
                return Err("poke needs some hex to send".to_string());
            }
            let mut frames = vec![chargedeck_ble::unhex(&hex)?];
            frames.extend(then);
            Command::Poke { frames, to }
        }
        "history" | "runs" => Command::History { limit, pack },
        "settings" => Command::Settings {
            volume: match volume {
                Some(text) => Some(
                    chargedeck_x1::ovonic::Volume::parse(&text)
                        .ok_or_else(|| format!("{text:?} is not off, low, medium or high"))?,
                ),
                None => None,
            },
            chime: match chime {
                Some(text) => Some(
                    chargedeck_x1::ovonic::Chime::parse(&text)
                        .ok_or_else(|| format!("{text:?} is not once or repeat"))?,
                ),
                None => None,
            },
            force,
        },
        "packs" => Command::Packs,
        "pack" => Command::Pack {
            change: pack_change(&positional)?,
        },
        "bind" if clear => Command::Bind {
            serial: String::new(),
            channel: None,
        },
        "bind" => Command::Bind {
            serial: positional
                .first()
                .cloned()
                .ok_or_else(|| "bind needs the serial from the pack's label".to_string())?,
            channel: match channel {
                Some(text) => Some(parse_channel(&text)?),
                None => None,
            },
        },
        "forget" => Command::Forget {
            session: positional
                .first()
                .cloned()
                .ok_or_else(|| "forget needs a run to remove".to_string())?,
        },
        "compact" => Command::Compact { keep_traces_days },
        other => return Err(format!("{other} is not a command")),
    };

    Ok(Options {
        command,
        scan: Duration::from_secs(scan),
        seconds: Duration::from_secs(seconds),
        name,
        id,
        trace,
        all,
        raw,
        learn_after,
        from,
        no_response,
        every: Duration::from_secs(every.max(5)),
        connect,
        history,
        serve,
        state_file: out.unwrap_or_default(),
    })
}

/// Read a channel as the front panel names it, or as the wire numbers it.
///
/// Both, because the panel says A and B while everything underneath counts
/// from one, and whoever is typing should not have to know that.
fn parse_channel(text: &str) -> Result<u8, String> {
    match text.trim().to_ascii_uppercase().as_str() {
        "A" | "1" => Ok(1),
        "B" | "2" => Ok(2),
        other => Err(format!("{other:?} is not channel A or B")),
    }
}

/// Parse the words after `pack`.
///
/// Subcommands rather than switches because every one of these takes a
/// different shape, and `pack rate lihv-6s 1050` reads better than four
/// mutually exclusive flags that have to be checked against each other.
fn pack_change(words: &[String]) -> Result<PackChange, String> {
    let verb = words
        .first()
        .ok_or_else(|| "pack needs name, rate, retire, restore, add or move".to_string())?;
    let rest = &words[1..];
    let first = |what: &str| -> Result<String, String> {
        rest.first()
            .cloned()
            .ok_or_else(|| format!("pack {verb} needs {what}"))
    };

    match verb.as_str() {
        "name" => {
            let id = first("a pack")?;
            let name = rest[1..].join(" ");
            if name.trim().is_empty() {
                return Err("pack name needs something to call it".to_string());
            }
            Ok(PackChange::Name { id, name })
        }
        "rate" => {
            let id = first("a pack")?;
            let mah: u32 = rest
                .get(1)
                .ok_or_else(|| "pack rate needs a capacity in mAh".to_string())?
                .parse()
                .map_err(|_| "pack rate wants a number of mAh".to_string())?;
            Ok(PackChange::Rate {
                id,
                // Zero is how the capacity gets cleared again, since there is
                // no such thing as a pack that holds nothing.
                mah: (mah > 0).then_some(mah),
            })
        }
        "retire" => Ok(PackChange::Retire {
            id: first("a pack")?,
            retired: true,
        }),
        "restore" => Ok(PackChange::Retire {
            id: first("a pack")?,
            retired: false,
        }),
        "add" => {
            let chemistry = first("a chemistry, such as LiHV")?;
            let cells: u8 = rest
                .get(1)
                .ok_or_else(|| "pack add needs a cell count".to_string())?
                .trim_end_matches(['s', 'S'])
                .parse()
                .map_err(|_| "pack add wants a cell count, such as 6".to_string())?;
            Ok(PackChange::Add {
                chemistry,
                cells,
                name: rest
                    .get(2..)
                    .map(|words| words.join(" "))
                    .unwrap_or_default(),
            })
        }
        "move" => Ok(PackChange::Move {
            session: first("a run")?,
            pack: rest
                .get(1)
                .cloned()
                .ok_or_else(|| "pack move needs a pack to move it to".to_string())?,
        }),
        other => Err(format!(
            "{other} is not name, rate, retire, restore, add or move"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Options, String> {
        parse(line.split_whitespace().map(str::to_string))
    }

    #[test]
    fn the_shortest_useful_command_line_parses() {
        let options = parsed("scan").unwrap();
        assert_eq!(options.command, Command::Scan);
        assert_eq!(options.scan, Duration::from_secs(10));
        assert!(!options.all);
    }

    #[test]
    fn a_capture_takes_a_file_and_a_bench_note() {
        let options =
            parsed("capture captures/first.txt --note 4S_on_channel_A --seconds 600").unwrap();
        assert_eq!(
            options.command,
            Command::Capture {
                path: "captures/first.txt".to_string(),
                note: Some("4S_on_channel_A".to_string()),
            }
        );
        assert_eq!(options.seconds, Duration::from_secs(600));
    }

    #[test]
    fn poke_accepts_every_hex_spelling_and_a_target() {
        let options = parsed("poke 0xAA,0x55 --to FFF2").unwrap();
        assert_eq!(
            options.command,
            Command::Poke {
                frames: vec![vec![0xAA, 0x55]],
                to: Some("FFF2".to_string()),
            }
        );
    }

    #[test]
    fn the_record_commands_parse() {
        assert_eq!(parsed("packs").unwrap().command, Command::Packs);
        assert_eq!(
            parsed("history --limit 5 --pack lihv-6s").unwrap().command,
            Command::History {
                limit: 5,
                pack: Some("lihv-6s".to_string()),
            }
        );
        // A sensible default rather than every run ever recorded.
        assert_eq!(
            parsed("history").unwrap().command,
            Command::History {
                limit: 20,
                pack: None
            }
        );
        assert_eq!(
            parsed("compact --keep-traces 90").unwrap().command,
            Command::Compact {
                keep_traces_days: Some(90)
            }
        );
    }

    #[test]
    fn a_pack_can_be_named_in_words_that_contain_spaces() {
        assert_eq!(
            parsed("pack name lihv-6s Tattu R-Line 1050")
                .unwrap()
                .command,
            Command::Pack {
                change: PackChange::Name {
                    id: "lihv-6s".to_string(),
                    name: "Tattu R-Line 1050".to_string(),
                }
            }
        );
    }

    #[test]
    fn a_rating_of_nought_clears_it_rather_than_claiming_an_empty_pack() {
        let cleared = parsed("pack rate lihv-6s 0").unwrap().command;
        assert_eq!(
            cleared,
            Command::Pack {
                change: PackChange::Rate {
                    id: "lihv-6s".to_string(),
                    mah: None
                }
            }
        );
        assert_eq!(
            parsed("pack rate lihv-6s 1050").unwrap().command,
            Command::Pack {
                change: PackChange::Rate {
                    id: "lihv-6s".to_string(),
                    mah: Some(1050)
                }
            }
        );
    }

    #[test]
    fn a_cell_count_is_accepted_the_way_people_write_it() {
        for spelling in ["6", "6S", "6s"] {
            assert_eq!(
                parsed(&format!("pack add LiHV {spelling} Spare"))
                    .unwrap()
                    .command,
                Command::Pack {
                    change: PackChange::Add {
                        chemistry: "LiHV".to_string(),
                        cells: 6,
                        name: "Spare".to_string(),
                    }
                }
            );
        }
    }

    #[test]
    fn retire_and_restore_are_the_same_change_either_way_round() {
        assert_eq!(
            parsed("pack retire lihv-6s").unwrap().command,
            Command::Pack {
                change: PackChange::Retire {
                    id: "lihv-6s".to_string(),
                    retired: true
                }
            }
        );
        assert_eq!(
            parsed("pack restore lihv-6s").unwrap().command,
            Command::Pack {
                change: PackChange::Retire {
                    id: "lihv-6s".to_string(),
                    retired: false
                }
            }
        );
    }

    #[test]
    fn an_incomplete_pack_command_says_what_is_missing() {
        assert!(parsed("pack").unwrap_err().contains("name, rate, retire"));
        assert!(parsed("pack name").unwrap_err().contains("needs a pack"));
        assert!(parsed("pack name lihv-6s").unwrap_err().contains("call it"));
        assert!(parsed("pack rate lihv-6s").unwrap_err().contains("mAh"));
        assert!(parsed("pack rate lihv-6s lots")
            .unwrap_err()
            .contains("number"));
        assert!(parsed("pack move c1-1").unwrap_err().contains("move it to"));
        assert!(parsed("pack sing lihv-6s").unwrap_err().contains("is not"));
    }

    #[test]
    fn poke_sends_several_frames_in_the_order_given() {
        let options = parsed("poke A5 --then B6 --then C7").unwrap();
        assert_eq!(
            options.command,
            Command::Poke {
                frames: vec![vec![0xA5], vec![0xB6], vec![0xC7]],
                to: None,
            }
        );
    }

    #[test]
    fn both_spellings_of_analyse_work() {
        for line in ["analyze c.txt", "analyse c.txt"] {
            assert_eq!(
                parsed(line).unwrap().command,
                Command::Analyze {
                    path: "c.txt".to_string()
                }
            );
        }
    }

    #[test]
    fn a_missing_value_is_a_message_rather_than_a_panic() {
        assert!(parsed("watch --name").is_err());
        assert!(parsed("watch --seconds banana").is_err());
        assert!(parsed("capture").is_err());
        assert!(parsed("fly").is_err());
    }

    #[test]
    fn asking_for_help_is_not_an_error_message() {
        assert_eq!(parsed("--help"), Err(String::new()));
        assert_eq!(parsed("watch -h"), Err(String::new()));
    }

    #[test]
    fn probe_defaults_to_the_curated_list_and_no_recording() {
        assert_eq!(
            parsed("probe").unwrap().command,
            Command::Probe {
                sweep: false,
                capture: None
            }
        );
        assert_eq!(
            parsed("probe --sweep --capture captures/p.txt")
                .unwrap()
                .command,
            Command::Probe {
                sweep: true,
                capture: Some("captures/p.txt".to_string())
            }
        );
    }

    #[test]
    fn the_agent_takes_its_file_either_way_round() {
        assert_eq!(
            parsed("agent --out /tmp/state.json").unwrap().command,
            Command::Agent {
                out: "/tmp/state.json".to_string()
            }
        );
        assert_eq!(
            parsed("agent /tmp/state.json").unwrap().command,
            Command::Agent {
                out: "/tmp/state.json".to_string()
            }
        );
        assert!(
            parsed("agent").is_err(),
            "the agent must be told where to write"
        );
    }

    #[test]
    fn a_snapshot_prints_when_it_is_given_nowhere_to_write() {
        assert_eq!(
            parsed("snapshot").unwrap().command,
            Command::Snapshot { out: None }
        );
    }

    #[test]
    fn the_connection_mode_parses_and_defaults_to_auto() {
        assert_eq!(parsed("agent /tmp/a").unwrap().connect, Connect::Auto);
        assert_eq!(
            parsed("agent /tmp/a --connect hold").unwrap().connect,
            Connect::Hold
        );
        assert_eq!(
            parsed("agent /tmp/a --connect SAMPLE").unwrap().connect,
            Connect::Sample
        );
        assert!(parsed("agent /tmp/a --connect sometimes").is_err());
    }

    #[test]
    fn the_agent_interval_has_a_floor() {
        // A one second interval would reconnect constantly and lock the phone
        // app out for good, so it is clamped rather than obeyed.
        assert_eq!(
            parsed("agent /tmp/a --every 1").unwrap().every,
            Duration::from_secs(5)
        );
        assert_eq!(
            parsed("agent /tmp/a --every 300").unwrap().every,
            Duration::from_secs(300)
        );
    }

    #[test]
    fn writes_can_be_forced_to_go_without_a_response() {
        assert!(parsed("poke A5 --no-response").unwrap().no_response);
        assert!(!parsed("poke A5").unwrap().no_response);
    }

    #[test]
    fn a_sweep_can_be_resumed_at_one_byte() {
        assert_eq!(parsed("probe --sweep --from 4F").unwrap().from, Some(0x4F));
        assert_eq!(
            parsed("probe --sweep --from 0x00").unwrap().from,
            Some(0x00)
        );
        assert!(parsed("probe --from 4F5A").is_err());
        assert_eq!(parsed("probe").unwrap().from, None);
    }

    #[test]
    fn learning_can_be_switched_off() {
        assert_eq!(parsed("watch --learn-after 0").unwrap().learn_after, 0);
    }
}
