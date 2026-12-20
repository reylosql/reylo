//! A command whose standard output is a pipe with no reader, as `reylo analyze src | head` leaves it
//! once `head` has read its line, exits with 0 and says nothing, whatever it prints.

use std::path::PathBuf;
use std::process::{Command, Output};

struct Project(PathBuf);

impl Project {
    fn new() -> Project {
        static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("reylo-stdout-{}-{}", std::process::id(), MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("q")).unwrap();
        std::fs::write(dir.join(".reylo.yaml"), "direct_url: sqlite:./app.db\n").unwrap();
        // An empty file is an empty SQLite database, which `reylo run` writes to.
        std::fs::write(dir.join("app.db"), "").unwrap();
        let made = Command::new(env!("CARGO_BIN_EXE_reylo")).args(["run", "create table users (id integer primary key, name text not null)"]).current_dir(&dir).env_remove("DATABASE_URL").output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        for n in 0..3 {
            std::fs::write(dir.join(format!("q/q{n}.sql")), "select id, name from users where id = :id\n").unwrap();
        }
        Project(dir)
    }

    /// `reylo <args>` with its standard output a pipe whose reading end is closed already.
    fn unread(&self, args: &[&str]) -> Output {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        Command::new(env!("CARGO_BIN_EXE_reylo")).args(args).current_dir(&self.0).env_remove("DATABASE_URL").env_remove("REYLO_CONFIG").stdout(writer).output().unwrap()
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_command_whose_output_has_no_reader_exits_with_0() {
    let project = Project::new();
    for args in [&["analyze", "q"][..], &["analyze", "q", "--format", "yaml"], &["analyze", "q", "--format", "typescript"], &["lint", "q"], &["run", "select * from users", "--format", "jsonl"], &["--help"], &["--version"], &["migrate", "--help"], &["analyze", "--help"], &["agent", "docs"], &["agent", "docs", "--page", "/docs/postgres"], &["agent", "skill", "reylo"]] {
        let out = project.unread(args);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success() && !stderr.contains("panicked"), "reylo {}: {:?}\n{stderr}", args.join(" "), out.status);
    }
}

/// Rows that can't be written, as to a full disk, fail the command: a program that asked for them
/// must not take what it got for all of them.
#[cfg(target_os = "linux")]
#[test]
fn rows_that_cannot_be_written_fail_the_command() {
    let project = Project::new();
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reylo")).args(["run", "--format", "json", "select 1 as a"]).current_dir(&project.0).env_remove("DATABASE_URL").env_remove("REYLO_CONFIG").stdout(full).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("reylo run: can't write to standard output"), "{stderr}");
}
