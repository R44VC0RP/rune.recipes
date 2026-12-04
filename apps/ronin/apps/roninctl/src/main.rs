//! `roninctl`: control a DJI Ronin-SC over Bluetooth LE from a terminal or an agent.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use ronin_core::link::{self, Options};
use ronin_core::program::fmt_num;
use ronin_core::{Axes, Cancel, Error, MoveAck, Outcome, PlayEvent, Program, Ronin, Selector, player};
use serde_json::json;

#[derive(Parser)]
#[command(name = "roninctl", version, about = "Control a DJI Ronin-SC gimbal over Bluetooth LE.")]
struct Cli {
    /// Connect to the device with this identifier (from `roninctl scan`).
    #[arg(long, global = true)]
    id: Option<String>,
    /// Connect to the first device whose name contains this text.
    #[arg(long, global = true)]
    name: Option<String>,
    /// Seconds to scan for the gimbal before giving up.
    #[arg(long, global = true, default_value_t = 10.0)]
    scan_timeout: f64,
    /// Print every DUML frame sent and received to stderr.
    #[arg(short, long, global = true)]
    verbose: bool,
    /// Machine-readable output: JSON (one object per line for streams).
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List nearby devices that look like a Ronin.
    Scan {
        #[arg(long, default_value_t = 5.0)]
        seconds: f64,
        /// List every device, not just likely Ronins.
        #[arg(long)]
        all: bool,
    },
    /// Stream the live pan, tilt and roll angles (until Ctrl-C, or for --seconds).
    Telemetry {
        #[arg(long)]
        seconds: Option<f64>,
    },
    /// Drive axes at degrees per second for --seconds, then stop.
    Speed {
        #[arg(long, allow_negative_numbers = true)]
        pan: Option<f64>,
        #[arg(long, allow_negative_numbers = true)]
        tilt: Option<f64>,
        #[arg(long, allow_negative_numbers = true)]
        roll: Option<f64>,
        #[arg(long)]
        seconds: f64,
    },
    /// Move to absolute angles in degrees over --seconds (0.1 to 25.5). Axes left out stay put.
    Move {
        #[arg(long, allow_negative_numbers = true)]
        pan: Option<f64>,
        #[arg(long, allow_negative_numbers = true)]
        tilt: Option<f64>,
        #[arg(long, allow_negative_numbers = true)]
        roll: Option<f64>,
        #[arg(long, default_value_t = 2.0)]
        seconds: f64,
    },
    /// Run a keyframe program (the JSON the Ronin app opens and saves).
    Play {
        program: PathBuf,
        /// Only validate the program and print its keyframes; don't connect.
        #[arg(long)]
        check: bool,
    },
}

fn main() -> ExitCode {
    // Before any Bluetooth: macOS must ask about roninctl, not the terminal or agent running it.
    ronin_core::responsible::own_permission();
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("roninctl: {e}");
            return ExitCode::FAILURE;
        }
    };
    runtime.block_on(async_main(cli))
}

async fn async_main(cli: Cli) -> ExitCode {
    let cancel = Cancel::new();
    tokio::spawn({
        let cancel = cancel.clone();
        async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.cancel();
                // A second Ctrl-C quits at once.
                if tokio::signal::ctrl_c().await.is_ok() {
                    std::process::exit(130);
                }
            }
        }
    });
    match run(&cli, &cancel).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Cancelled) => ExitCode::from(130),
        Err(e) => {
            if cli.json {
                println!("{}", json!({ "error": e.to_string() }));
            } else {
                eprintln!("roninctl: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

fn seconds_arg(name: &str, v: f64) -> Result<Duration, Error> {
    if !v.is_finite() || v <= 0.0 {
        return Err(Error::Invalid(format!("--{name} must be a positive number of seconds")));
    }
    Ok(Duration::from_secs_f64(v))
}

async fn run(cli: &Cli, cancel: &Cancel) -> Result<(), Error> {
    // Everything that can be checked without Bluetooth is checked first.
    let program = match &cli.command {
        Command::Play { program, check } => {
            let p = Program::load(program)?;
            if *check {
                print_program(&p, cli.json);
                return Ok(());
            }
            Some(p)
        }
        Command::Scan { seconds, all } => return scan(*seconds, *all, cli.json).await,
        Command::Speed { pan, tilt, roll, seconds } => {
            let axes = Axes { pan: *pan, tilt: *tilt, roll: *roll };
            if axes.is_empty() {
                return Err(Error::Invalid("give at least one of --pan, --tilt and --roll".into()));
            }
            axes.check("degrees per second").map_err(Error::Invalid)?;
            seconds_arg("seconds", *seconds)?;
            None
        }
        Command::Move { pan, tilt, roll, seconds } => {
            let axes = Axes { pan: *pan, tilt: *tilt, roll: *roll };
            if axes.is_empty() {
                return Err(Error::Invalid("give at least one of --pan, --tilt and --roll".into()));
            }
            axes.check("degrees").map_err(Error::Invalid)?;
            ronin_core::gimbal::check_move_seconds(*seconds).map_err(Error::Invalid)?;
            None
        }
        Command::Telemetry { seconds } => {
            if let Some(s) = seconds {
                seconds_arg("seconds", *s)?;
            }
            None
        }
    };

    let options = Options {
        selector: Selector { id: cli.id.clone(), name: cli.name.clone() },
        scan_timeout: seconds_arg("scan-timeout", cli.scan_timeout)?,
        trace: cli.verbose,
    };
    let ronin = Ronin::connect(&options, Some(cancel)).await?;
    if !cli.json {
        eprintln!("connected to {} ({})", ronin.info.label(), ronin.info.id);
        if ronin.received() == 0 {
            eprintln!("note: nothing received from the gimbal yet");
        }
    }
    let result = match &cli.command {
        Command::Telemetry { seconds } => telemetry(&ronin, seconds.map(Duration::from_secs_f64), cancel, cli.json).await,
        Command::Speed { pan, tilt, roll, seconds } => {
            let axes = Axes { pan: *pan, tilt: *tilt, roll: *roll };
            let r = ronin.drive(&axes, *seconds, cancel).await;
            report_end(&ronin, cli.json, if r.is_ok() { "done" } else { "stopped" });
            r
        }
        Command::Move { pan, tilt, roll, seconds } => {
            let axes = Axes { pan: *pan, tilt: *tilt, roll: *roll };
            match ronin.move_to(&axes, *seconds).await {
                Ok(ack) => {
                    report_ack(ack, None, cli.json);
                    let r = ronin.sleep(Duration::from_secs_f64(*seconds), cancel).await;
                    report_end(&ronin, cli.json, if r.is_ok() { "done" } else { "interrupted" });
                    r
                }
                Err(e) => Err(e),
            }
        }
        Command::Play { .. } => match &program {
            Some(p) => play(&ronin, p, cancel, cli.json).await,
            None => Ok(()),
        },
        Command::Scan { .. } => Ok(()),
    };
    ronin.disconnect().await;
    result
}

async fn scan(seconds: f64, all: bool, as_json: bool) -> Result<(), Error> {
    let duration = seconds_arg("seconds", seconds)?;
    if !as_json {
        eprintln!("scanning for {} s…", fmt_num(seconds));
    }
    let found = link::scan(duration, |f| {
        if !as_json && (all || f.looks_like_ronin()) {
            println!("{}", found_line(f));
        }
    })
    .await?;
    let shown: Vec<_> = found.into_iter().filter(|f| all || f.looks_like_ronin()).collect();
    if as_json {
        println!("{}", serde_json::to_string(&shown).unwrap_or_default());
    } else if shown.is_empty() {
        eprintln!("no Ronin seen (try --all, and make sure the Ronin app isn't connected to it)");
    }
    Ok(())
}

fn found_line(f: &ronin_core::Found) -> String {
    let rssi = f.rssi.map_or("    ".into(), |r| format!("{r:4}"));
    format!("{}  {} dBm  {}{}", f.id, rssi, f.name.as_deref().unwrap_or("(no name)"), if f.fff0 { "  [FFF0]" } else { "" })
}

async fn telemetry(ronin: &Ronin, seconds: Option<Duration>, cancel: &Cancel, as_json: bool) -> Result<(), Error> {
    let start = Instant::now();
    let mut rx = ronin.watch_attitude();
    let deadline = seconds.map(|s| tokio::time::Instant::now() + s);
    let mut warned = false;
    loop {
        let quiet = tokio::time::sleep(Duration::from_secs(3));
        tokio::select! {
            changed = rx.changed() => {
                if changed.is_err() { return Err(Error::Disconnected); }
                let Some(r) = *rx.borrow_and_update() else { continue };
                let t = r.at.duration_since(start).as_secs_f64();
                let a = r.attitude;
                if as_json {
                    println!("{}", json!({ "t": (t * 1000.0).round() / 1000.0, "pan": a.pan, "tilt": a.tilt, "roll": a.roll }));
                } else {
                    println!("{t:8.2} s  pan {:7.1}  tilt {:7.1}  roll {:7.1}", a.pan, a.tilt, a.roll);
                }
            }
            _ = quiet, if !warned => {
                warned = true;
                eprintln!("no attitude push (04/05) in 3 s; still listening");
            }
            _ = async { match deadline { Some(d) => tokio::time::sleep_until(d).await, None => std::future::pending().await } } => return Ok(()),
            _ = cancel.cancelled() => return Ok(()),
            _ = ronin.closed() => return Err(Error::Disconnected),
        }
    }
}

async fn play(ronin: &Ronin, program: &Program, cancel: &Cancel, as_json: bool) -> Result<(), Error> {
    let outcome = player::play(ronin, program, cancel, |event| match event {
        PlayEvent::Moving { index, count, seconds, ack } => {
            let k = &program.keyframes[index];
            if as_json {
                println!("{}", json!({ "event": "moving", "keyframe": index + 1, "of": count, "seconds": seconds, "ack": ack_name(ack), "pan": k.pan, "tilt": k.tilt, "roll": k.roll }));
            } else {
                println!("keyframe {}/{count}: {} over {} s", index + 1, target_text(k.pan, k.tilt, k.roll), fmt_num(seconds));
                report_ack(ack, Some(index), false);
            }
        }
        PlayEvent::Holding { index, count, seconds } => {
            if as_json {
                println!("{}", json!({ "event": "holding", "keyframe": index + 1, "of": count, "seconds": seconds }));
            } else {
                println!("keyframe {}/{count}: hold {} s", index + 1, fmt_num(seconds));
            }
        }
    })
    .await?;
    match outcome {
        Outcome::Finished => report_end(ronin, as_json, "finished"),
        Outcome::Stopped { held } => {
            report_end(ronin, as_json, if held { "stopped (held in place)" } else { "stopped" });
        }
    }
    Ok(())
}

fn print_program(p: &Program, as_json: bool) {
    if as_json {
        println!("{}", json!({ "ok": true, "keyframes": p.keyframes.len(), "seconds": p.total_seconds(), "name": p.name }));
        return;
    }
    println!("{}: {} keyframes, {} s", p.name.as_deref().unwrap_or("program"), p.keyframes.len(), fmt_num(p.total_seconds()));
    for (i, k) in p.keyframes.iter().enumerate() {
        println!("  {:>2}. {} over {} s, hold {} s", i + 1, target_text(k.pan, k.tilt, k.roll), fmt_num(k.duration), fmt_num(k.hold));
    }
}

fn target_text(pan: Option<f64>, tilt: Option<f64>, roll: Option<f64>) -> String {
    let part = |name: &str, v: Option<f64>| v.map(|v| format!("{name} {}", fmt_num(v)));
    let parts: Vec<String> = [part("pan", pan), part("tilt", tilt), part("roll", roll)].into_iter().flatten().collect();
    parts.join(", ")
}

fn ack_name(ack: MoveAck) -> String {
    match ack {
        MoveAck::Accepted => "accepted".into(),
        MoveAck::Rejected(code) => format!("rejected:{code}"),
        MoveAck::Unconfirmed => "unconfirmed".into(),
    }
}

fn report_ack(ack: MoveAck, index: Option<usize>, as_json: bool) {
    if as_json {
        if index.is_none() {
            println!("{}", json!({ "event": "moving", "ack": ack_name(ack) }));
        }
        return;
    }
    match ack {
        MoveAck::Accepted => {}
        MoveAck::Rejected(code) => eprintln!("warning: the gimbal answered the move with code {code}"),
        MoveAck::Unconfirmed => eprintln!("warning: no ACK for the move after 3 tries (it may still move)"),
    }
}

fn report_end(ronin: &Ronin, as_json: bool, status: &str) {
    let a = ronin.attitude().map(|r| r.attitude);
    if as_json {
        println!("{}", json!({ "event": "end", "status": status, "attitude": a }));
    } else if let Some(a) = a {
        println!("{status}: pan {}  tilt {}  roll {}", fmt_num(a.pan), fmt_num(a.tilt), fmt_num(a.roll));
    } else {
        println!("{status}");
    }
}
