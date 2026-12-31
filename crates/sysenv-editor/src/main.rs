//! Command-line entry point for SysEnv Editor.

use std::process::ExitCode;

use sysenv_editor::{run, RunOptions};

const HELP: &str = "\
SysEnv Editor — manage Linux environment variables

Usage:
  sysenv-editor                Launch the GTK4 application
  sysenv-editor --version      Print version information
  sysenv-editor --help         Show this help

Development:
  sysenv-editor --smoke-test   Render the real window with sample data, print a
                               summary and exit. Useful with xvfb-run in CI.

System scope edits /etc/environment through pkexec and the installed
sysenv-helper. User scope edits ~/.config/environment.d/90-sysenv-editor.conf.
";

fn print_help() {
    print!("{HELP}");
}

fn main() -> ExitCode {
    let mut options = RunOptions::default();
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--version" | "-V" => {
                println!("sysenv-editor {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            "--smoke-test" => options.smoke_test = true,
            other => {
                eprintln!("Unknown argument: {other}\n");
                print_help();
                return ExitCode::from(2);
            }
        }
    }

    let code = run(options);
    ExitCode::from(code.get())
}
