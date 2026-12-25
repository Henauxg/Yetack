//! A fake model server for the integration tests: `fake-model <word> <port> <folder>`.
//!
//! - `serve`: serves until `stop`, in the foreground.
//! - `start`: starts `serve` in the background and ends, while the server keeps its output open.
//! - `stop`: asks the server on the port to end.
//! - `fail`: says why and ends with code 3.
//! - `ask`: asks a question, and starts nothing without an answer.
//!
//! The server adds a line to `runs` in the folder as it starts. It answers 503 while the folder
//! holds a file `loading`, and 200 after.

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, ExitCode};

const STOP_PATH: &str = "/stop";
const LOADING_FILE: &str = "loading";
const RUNS_FILE: &str = "runs";

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("fake-model: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<ExitCode> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [word, port, folder] = args.as_slice() else {
        return Err(io::Error::other("expected a word, a port and a folder"));
    };
    match word.as_str() {
        "serve" => serve(port, Path::new(folder))?,
        "start" => {
            println!("starting the model");
            Command::new(std::env::current_exe()?)
                .args(["serve", port, folder])
                .spawn()?;
        }
        "stop" => {
            ask(port, STOP_PATH)?;
        }
        "fail" => {
            println!("loading the model");
            eprintln!("not enough memory");
            return Ok(ExitCode::from(3));
        }
        "ask" => {
            println!("Start anyway?");
            let mut answer = String::new();
            io::stdin().read_line(&mut answer)?;
            if answer.trim() != "y" {
                return Ok(ExitCode::FAILURE);
            }
        }
        other => return Err(io::Error::other(format!("no word `{other}`"))),
    }
    Ok(ExitCode::SUCCESS)
}

fn ask(port: &str, path: &str) -> io::Result<()> {
    let mut stream = TcpStream::connect(format!("127.0.0.1:{port}"))?;
    write!(stream, "GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    Ok(())
}

fn serve(port: &str, folder: &Path) -> io::Result<()> {
    let listener = TcpListener::bind(format!("127.0.0.1:{port}"))?;
    let mut runs = OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join(RUNS_FILE))?;
    writeln!(runs, "run")?;
    for stream in listener.incoming() {
        let mut stream = stream?;
        let mut line = String::new();
        // A daemon that dies breaks its connection off.
        if BufReader::new(stream.try_clone()?)
            .read_line(&mut line)
            .is_err()
        {
            continue;
        }
        let status = if folder.join(LOADING_FILE).exists() {
            "503 Service Unavailable"
        } else {
            "200 OK"
        };
        // The one that asked may have left.
        let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
        if line.contains(STOP_PATH) {
            break;
        }
    }
    Ok(())
}
