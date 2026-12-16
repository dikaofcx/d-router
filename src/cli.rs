use std::{
    env,
    ffi::OsStr,
    io::{self, IsTerminal, Write},
    process::{Command, Stdio},
};

use anyhow::{Context, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Stop,
    Update,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuCommand {
    Status,
    Dashboard,
    Update,
    Stop,
    Help,
}

pub fn is_interactive() -> bool {
    should_show_menu(
        io::stdin().is_terminal(),
        io::stdout().is_terminal(),
        env::var_os("D_ROUTER_TUI").as_deref(),
    )
}

fn should_show_menu(stdin_tty: bool, stdout_tty: bool, override_value: Option<&OsStr>) -> bool {
    if !stdin_tty || !stdout_tty {
        return false;
    }
    !matches!(
        override_value
            .and_then(OsStr::to_str)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("0" | "false" | "off")
    )
}

fn color_enabled() -> bool {
    color_enabled_for(io::stdout().is_terminal())
}

pub fn stderr_color_enabled() -> bool {
    color_enabled_for(io::stderr().is_terminal())
}

fn color_enabled_for(terminal: bool) -> bool {
    let term = env::var("TERM").ok();
    let no_color = env::var_os("NO_COLOR").is_some();
    let windows_color_ready = !cfg!(windows)
        || term.as_deref().is_some_and(|value| !value.is_empty())
        || env::var_os("WT_SESSION").is_some()
        || env::var_os("ANSICON").is_some();
    colors_allowed(terminal, no_color, term.as_deref(), windows_color_ready)
}

fn colors_allowed(
    stdout_tty: bool,
    no_color: bool,
    term: Option<&str>,
    windows_color_ready: bool,
) -> bool {
    stdout_tty && !no_color && term != Some("dumb") && windows_color_ready
}

fn uses_ascii_frame() -> bool {
    env::var("TERM").as_deref() == Ok("dumb")
}

fn paint(text: &str, ansi: &str, enabled: bool) -> String {
    if enabled {
        format!("\x1b[{ansi}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn render_menu(base_url: &str, version: &str, color: bool, ascii: bool) -> String {
    let (
        top_left,
        top_right,
        bottom_left,
        bottom_right,
        horizontal,
        vertical,
        divider_left,
        divider_right,
        online,
    ) = if ascii {
        ("+", "+", "+", "+", "-", "|", "+", "+", "*")
    } else {
        ("╭", "╮", "╰", "╯", "─", "│", "├", "┤", "●")
    };
    let title = paint("D-router", "1;38;2;91;181;255", color);
    let status = paint("RUNNING", "1;38;2;113;220;167", color);
    let version = paint(version, "38;2;173;190;205", color);
    let key = |value: &str| paint(value, "1;38;2;91;181;255", color);
    let dash_url = format!("{base_url}/overview");
    let api_url = format!("{base_url}/v1");
    let divider = horizontal.repeat(54);
    let top_fill = horizontal.repeat(21);
    let mut rows = vec![
        format!("{top_left}{horizontal}{title} · LOCAL ROUTING CONSOLE {top_fill}{top_right}"),
        format!("{vertical}  STATUS    {online} {status}  ·  version {version}"),
        format!("{vertical}  DASHBOARD {dash_url}"),
        format!("{vertical}  API       {api_url}"),
        format!("{divider_left}{divider}{divider_right}"),
        format!(
            "{vertical}  {}  Status          Show listener and gateway version",
            key("S")
        ),
        format!(
            "{vertical}  {}  Open dashboard  Launch the local dashboard",
            key("D")
        ),
        format!(
            "{vertical}  {}  Update          Verify the latest GitHub release",
            key("U")
        ),
        format!(
            "{vertical}  {}  Stop            Gracefully stop D-router",
            key("Q")
        ),
        format!("{bottom_left}{divider}{bottom_right}"),
    ];
    if ascii {
        for row in &mut rows {
            *row = row
                .replace(['╭', '╮', '╰', '╯'], "+")
                .replace('─', "-")
                .replace('│', "|")
                .replace(['├', '┤'], "+")
                .replace('·', "|")
                .replace('●', "*");
        }
    }
    rows.join("\n")
}

fn parse_command(input: &str) -> Option<MenuCommand> {
    match input.trim().to_ascii_lowercase().as_str() {
        "s" | "1" | "status" => Some(MenuCommand::Status),
        "d" | "2" | "dashboard" | "open" => Some(MenuCommand::Dashboard),
        "u" | "3" | "update" => Some(MenuCommand::Update),
        "q" | "4" | "quit" | "exit" | "stop" => Some(MenuCommand::Stop),
        "?" | "h" | "help" => Some(MenuCommand::Help),
        _ => None,
    }
}

fn confirm_update() -> io::Result<bool> {
    print!(
        "Update will stop the server, verify and install the official stable binary, then exit. Continue? [y/N] "
    );
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(matches!(
        input.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

pub fn run_menu(address: &str, version: &str) -> Result<MenuAction> {
    let base_url = format!("http://{address}");
    let color = color_enabled();
    let ascii = uses_ascii_frame();
    loop {
        println!("\n{}", render_menu(&base_url, version, color, ascii));
        print!("  Action [s/d/u/q] (or ? for help) > ");
        io::stdout()
            .flush()
            .context("Could not display the D-router menu prompt")?;

        let mut input = String::new();
        let bytes = io::stdin()
            .read_line(&mut input)
            .context("Could not read a D-router menu action")?;
        if bytes == 0 {
            println!("\nInput closed; stopping D-router gracefully.");
            return Ok(MenuAction::Stop);
        }

        match parse_command(&input) {
            Some(MenuCommand::Status) => {
                println!(
                    "\nD-router is running. Dashboard: {base_url}/overview  |  API: {base_url}/v1  |  version {version}"
                );
            }
            Some(MenuCommand::Dashboard) => {
                let url = format!("{base_url}/overview");
                match open_dashboard(&url) {
                    Ok(()) => println!("\nOpening dashboard: {url}"),
                    Err(error) => println!(
                        "\nCould not launch a browser automatically ({error}). Open this URL: {url}"
                    ),
                }
            }
            Some(MenuCommand::Update) => {
                if confirm_update().context("Could not read the update confirmation")? {
                    println!(
                        "\nStopping the gateway gracefully before the verified updater runs..."
                    );
                    return Ok(MenuAction::Update);
                }
                println!("Update cancelled; D-router is still running.");
            }
            Some(MenuCommand::Stop) => {
                println!("\nStopping D-router gracefully...");
                return Ok(MenuAction::Stop);
            }
            Some(MenuCommand::Help) => {
                println!(
                    "\nUse s/status, d/dashboard, u/update, or q/stop, then press Enter. Update requires a separate y confirmation."
                );
            }
            None => println!(
                "\nUnknown action. Choose s (status), d (dashboard), u (update), q (stop), or ? (help)."
            ),
        }
    }
}

fn open_dashboard(url: &str) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", "", url]);
        command
    };

    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.arg(url);
        command
    };

    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };

    #[cfg(target_os = "android")]
    let mut command = {
        if Command::new("termux-open-url")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        let mut command = Command::new("am");
        command.args(["start", "-a", "android.intent.action.VIEW", "-d", url]);
        command
    };

    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "android"
    )))]
    let mut command = {
        let _ = url;
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "automatic browser launch is not supported on this target",
        ));
    };

    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interactive_menu_requires_both_input_and_output_ttys() {
        assert!(should_show_menu(true, true, None));
        assert!(!should_show_menu(false, true, None));
        assert!(!should_show_menu(true, false, None));
        assert!(!should_show_menu(false, false, None));
    }

    #[test]
    fn menu_can_be_disabled_explicitly_without_affecting_non_tty_startup() {
        for value in ["0", "false", "off", "OFF"] {
            assert!(!should_show_menu(true, true, Some(OsStr::new(value))));
        }
        assert!(should_show_menu(true, true, Some(OsStr::new("1"))));
    }

    #[test]
    fn colors_respect_tty_no_color_and_dumb_terminal() {
        assert!(colors_allowed(true, false, Some("xterm-256color"), true));
        assert!(!colors_allowed(false, false, Some("xterm-256color"), true));
        assert!(!colors_allowed(true, true, Some("xterm-256color"), true));
        assert!(!colors_allowed(true, false, Some("dumb"), true));
        assert!(!colors_allowed(true, false, None, false));
    }

    #[test]
    fn menu_commands_have_clear_keyboard_shortcuts_and_text_aliases() {
        assert_eq!(parse_command(" s\n"), Some(MenuCommand::Status));
        assert_eq!(parse_command("STATUS"), Some(MenuCommand::Status));
        assert_eq!(parse_command("2"), Some(MenuCommand::Dashboard));
        assert_eq!(parse_command("dashboard"), Some(MenuCommand::Dashboard));
        assert_eq!(parse_command("u"), Some(MenuCommand::Update));
        assert_eq!(parse_command("update"), Some(MenuCommand::Update));
        assert_eq!(parse_command("q"), Some(MenuCommand::Stop));
        assert_eq!(parse_command("exit"), Some(MenuCommand::Stop));
        assert_eq!(parse_command("?"), Some(MenuCommand::Help));
        assert_eq!(parse_command("not-an-action"), None);
        assert_eq!(parse_command(""), None);
    }

    #[test]
    fn no_color_menu_has_no_escape_sequences_and_keeps_actions_readable() {
        let rendered = render_menu("http://127.0.0.1:20128", "0.1.1", false, false);
        assert!(!rendered.contains('\x1b'));
        for item in [
            "D-router",
            "RUNNING",
            "http://127.0.0.1:20128/overview",
            "Status",
            "Open dashboard",
            "Update",
            "Stop",
        ] {
            assert!(rendered.contains(item), "missing {item}");
        }
    }

    #[test]
    fn dumb_terminal_gets_ascii_fallback_without_ansi_control_sequences() {
        let rendered = render_menu("http://127.0.0.1:20128", "0.1.1", false, true);
        assert!(rendered.starts_with("+"));
        assert!(rendered.contains('|'));
        assert!(!rendered.contains('╭'));
        assert!(!rendered.contains('\x1b'));
    }

    #[test]
    fn colored_menu_uses_d_router_blue_only_when_allowed() {
        let rendered = render_menu("http://127.0.0.1:20128", "0.1.1", true, false);
        assert!(rendered.contains("\x1b[1;38;2;91;181;255mD-router\x1b[0m"));
        assert!(rendered.contains("\x1b[1;38;2;113;220;167mRUNNING\x1b[0m"));
    }
}
