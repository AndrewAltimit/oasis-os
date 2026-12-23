//! Internet radio commands for the terminal.
//!
//! Provides a `radio` command with subcommands for controlling internet
//! radio playback. Uses VFS-based IPC: reads status from `/var/radio/status`
//! and writes requests to `/var/radio/request`.

use oasis_types::error::OasisError;
use oasis_types::error::Result;
use oasis_types::ipc::{RADIO_REQUEST_PATH, RADIO_STATUS_PATH, RadioRequest, StationRef};

use crate::{CommandOutput, Environment};
const USAGE: &str = "radio [status|stations|play <name|index>|stop|vol [0-100]|\
                     fav <index>|genre [name]|info]";

/// The status document the host publishes. Station lines are indented.
fn status(env: &Environment<'_>) -> Result<String> {
    let data = env.vfs.read(RADIO_STATUS_PATH).unwrap_or_default();
    let text = String::from_utf8_lossy(&data).into_owned();
    if text.trim().is_empty() {
        return Err(OasisError::Command(
            "radio: not available on this host".into(),
        ));
    }
    Ok(text)
}

/// The status lines `keep` accepts.
fn status_lines(env: &Environment<'_>, keep: impl Fn(&str) -> bool) -> Result<CommandOutput> {
    let text = status(env)?;
    let lines: Vec<&str> = text.lines().filter(|l| keep(l)).collect();
    Ok(CommandOutput::Text(lines.join("\n")))
}

fn request(
    env: &mut Environment<'_>,
    request: &RadioRequest,
    message: String,
) -> Result<CommandOutput> {
    env.vfs
        .write(RADIO_REQUEST_PATH, request.to_line().as_bytes())?;
    Ok(CommandOutput::Text(message))
}

/// The genre in a station line, `  0  Name (genre) *`.
fn genre_of(line: &str) -> Option<&str> {
    let (_, rest) = line.rsplit_once('(')?;
    Some(rest.split(')').next().unwrap_or(rest))
}

define_command!(
    RadioCmd,
    "radio",
    "Control internet radio",
    USAGE,
    "audio",
    |args, env| {
        let subcmd = args.first().copied().unwrap_or("status");
        // Station and genre names have spaces in them.
        let rest = args.get(1..).unwrap_or(&[]).join(" ");
        let is_station = |l: &str| l.starts_with(' ');

        match subcmd {
            "status" => status_lines(env, |l| !is_station(l)),
            "stations" | "list" => status_lines(env, is_station),
            "tune" | "play" => {
                if rest.is_empty() {
                    return Err(OasisError::Command(
                        format!("usage: radio {subcmd} <name|index>").into(),
                    ));
                }
                let station = match rest.parse() {
                    Ok(index) => StationRef::Index(index),
                    Err(_) => StationRef::Name(rest.clone()),
                };
                request(
                    env,
                    &RadioRequest::Tune(station),
                    format!("Tuning to {rest}"),
                )
            },
            "stop" => request(env, &RadioRequest::Stop, "Stopping the radio".to_string()),
            "vol" if rest.is_empty() => status_lines(env, |l| l.starts_with("Volume:")),
            "vol" => {
                let volume = rest.parse().ok().filter(|v| *v <= 100).ok_or_else(|| {
                    OasisError::Command(format!("invalid volume: {rest} (0-100)").into())
                })?;
                request(
                    env,
                    &RadioRequest::Volume(volume),
                    format!("Radio volume: {volume}%"),
                )
            },
            "fav" => {
                if rest.is_empty() {
                    return Err(OasisError::Command("usage: radio fav <index>".into()));
                }
                let index = rest
                    .parse()
                    .map_err(|_| OasisError::Command(format!("invalid index: {rest}").into()))?;
                request(
                    env,
                    &RadioRequest::Favorite(index),
                    format!("Toggling station {index} as a favorite"),
                )
            },
            "genre" if rest.is_empty() => {
                let text = status(env)?;
                let mut genres: Vec<&str> = text
                    .lines()
                    .filter(|l| is_station(l))
                    .filter_map(genre_of)
                    .collect();
                genres.sort_unstable();
                genres.dedup();
                Ok(CommandOutput::Text(genres.join("\n")))
            },
            "genre" => {
                let filter = RadioRequest::Genre(Some(rest.clone()));
                request(env, &filter, format!("Showing {rest} stations in the app"))
            },
            "info" => status_lines(env, |l| {
                [
                    "Station:",
                    "Now Playing:",
                    "Buffer:",
                    "Source:",
                    "Collection:",
                ]
                .iter()
                .any(|key| l.starts_with(key))
            }),
            _ => Err(OasisError::Command(
                format!("unknown subcommand: {subcmd}\nusage: {USAGE}").into(),
            )),
        }
    }
);

register_commands!(register_radio_commands, [RadioCmd]);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::assert_text;
    use crate::{CommandOutput, CommandRegistry, Environment};
    use oasis_vfs::{MemoryVfs, Vfs};

    fn setup() -> (CommandRegistry, MemoryVfs) {
        let mut reg = CommandRegistry::new();
        register_radio_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/var").unwrap();
        vfs.mkdir("/var/radio").unwrap();
        (reg, vfs)
    }

    fn exec(reg: &CommandRegistry, vfs: &mut MemoryVfs, line: &str) -> Result<CommandOutput> {
        let mut env = Environment {
            cwd: "/".to_string(),
            vfs,
            power: None,
            time: None,
            usb: None,
            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        };
        reg.execute(line, &mut env)
    }

    const STATUS: &[u8] = b"State: stopped\nVolume: 80%\nStation: --\nNow Playing: --\n\
Stations: 3\n  0  Groove Salad (ambient) *\n  1  Jazz FM (jazz)\n  2  Drone Zone (ambient)";

    #[test]
    fn requests_reach_the_host_whole() {
        let (reg, mut vfs) = setup();
        for (line, request) in [
            ("radio tune 0", "tune 0"),
            // Only the first word of a name used to be sent.
            ("radio play Groove Salad", "tune Groove Salad"),
            ("radio stop", "stop"),
            ("radio vol 42", "vol 42"),
            ("radio fav 2", "fav 2"),
            ("radio genre deep house", "genre deep house"),
        ] {
            assert_text!(exec(&reg, &mut vfs, line).unwrap());
            let data = vfs.read(RADIO_REQUEST_PATH).unwrap();
            assert_eq!(String::from_utf8(data).unwrap(), request, "{line}");
        }
        for bad in [
            "radio tune",
            "radio vol abc",
            "radio vol 101",
            "radio fav",
            "radio fav x",
            "radio foo",
        ] {
            assert!(exec(&reg, &mut vfs, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_status_document_answers_the_questions() {
        let (reg, mut vfs) = setup();
        assert!(exec(&reg, &mut vfs, "radio").is_err(), "no host, no radio");
        vfs.write(RADIO_STATUS_PATH, STATUS).unwrap();
        for (line, want) in [
            (
                "radio",
                "State: stopped\nVolume: 80%\nStation: --\nNow Playing: --\nStations: 3",
            ),
            (
                "radio list",
                "  0  Groove Salad (ambient) *\n  1  Jazz FM (jazz)\n  2  Drone Zone (ambient)",
            ),
            ("radio vol", "Volume: 80%"),
            ("radio genre", "ambient\njazz"),
            ("radio info", "Station: --\nNow Playing: --"),
        ] {
            assert_eq!(
                assert_text!(exec(&reg, &mut vfs, line).unwrap()),
                want,
                "{line}"
            );
        }
    }
}
