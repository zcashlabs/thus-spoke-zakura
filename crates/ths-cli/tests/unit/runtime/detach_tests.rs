use super::*;

fn foreground(args: &[&str]) -> Vec<OsString> {
    foreground_args(args.iter().map(OsString::from))
}

#[test]
fn the_background_launcher_gets_the_same_command_in_the_foreground() {
    assert_eq!(
        foreground(&["--name", "ci", "start", "-d", "--no-auto-mine"]),
        [
            "--name",
            "ci",
            "start",
            "--no-auto-mine",
            "--no-open",
            "--json"
        ]
    );
    // clap refuses a flag given twice.
    assert_eq!(
        foreground(&["--json", "start", "--detach", "--no-open"]),
        ["--json", "start", "--no-open"]
    );
}
