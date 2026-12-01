//! Checks that this platform's pseudo-terminal spawns a child, carries its
//! output and input, resizes, and reports the child's exit.

use std::thread;
use std::time::Duration;

/// Smoke test: verify that spawning a simple command via PTY works
/// by checking that the process exits cleanly.
#[test]
fn pty_spawn_and_detect_exit() {
    // We cannot import PtyClient directly (private module), so we test
    // the underlying portable-pty crate to ensure it works on this platform.
    use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};

    let pty_system = NativePtySystem::default();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("failed to open PTY");

    let mut cmd = CommandBuilder::new("echo");
    cmd.arg("hello-from-pty");

    let mut child = pair.slave.spawn_command(cmd).expect("failed to spawn");
    drop(pair.slave);

    // Wait for exit.
    let status = child.wait().expect("failed to wait");
    assert!(status.success());
}

/// Verify that PTY output can be read and parsed by `alacritty_terminal`.
#[test]
fn pty_read_output_into_alacritty_terminal() {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::term::{self, Config, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};
    use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
    use std::io::Read;

    struct TerminalDimensions {
        rows: usize,
        cols: usize,
    }

    impl Dimensions for TerminalDimensions {
        fn total_lines(&self) -> usize {
            self.rows
        }

        fn screen_lines(&self) -> usize {
            self.rows
        }

        fn columns(&self) -> usize {
            self.cols
        }
    }

    let pty_system = NativePtySystem::default();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("failed to open PTY");

    let mut cmd = CommandBuilder::new("echo");
    cmd.arg("hello-from-pty");

    // The parent keeps its slave descriptor until the text has been read:
    // macOS throws away unread output once the last slave descriptor closes,
    // and a fast `echo` can exit before the first read.
    let mut child = pair.slave.spawn_command(cmd).expect("failed to spawn");

    let mut reader = pair
        .master
        .try_clone_reader()
        .expect("failed to clone reader");
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    let dimensions = TerminalDimensions { rows: 24, cols: 80 };
    let mut term = Term::new(Config::default(), &dimensions, VoidListener);

    // The slave stays open, so the reader sees no end of file: it runs on its
    // own thread and the test waits for the text against a deadline.
    let (chunks, received) = std::sync::mpsc::channel::<Vec<u8>>();
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || chunks.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut raw = Vec::new();
    while !String::from_utf8_lossy(&raw).contains("hello-from-pty") {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let chunk = received.recv_timeout(left).unwrap_or_else(|_| {
            panic!(
                "waited for 'hello-from-pty' from the child, read: {:?}",
                String::from_utf8_lossy(&raw)
            )
        });
        parser.advance(&mut term, &chunk);
        raw.extend_from_slice(&chunk);
    }

    child.wait().expect("failed to wait");
    drop(pair.slave);

    let renderable = term.renderable_content();
    let mut viewport = vec![String::new(); 24];
    for indexed in renderable.display_iter {
        let Some(point) = term::point_to_viewport(renderable.display_offset, indexed.point) else {
            continue;
        };
        let row = &mut viewport[point.line];
        while row.len() < indexed.point.column.0 {
            row.push(' ');
        }
        row.push(indexed.cell.c);
        if let Some(zerowidth) = indexed.cell.zerowidth() {
            for ch in zerowidth {
                row.push(*ch);
            }
        }
    }
    assert!(
        viewport.iter().any(|line| line.contains("hello-from-pty")),
        "Expected 'hello-from-pty' in terminal output"
    );
}

/// Verify that writing to the PTY sends input to the child.
#[test]
fn pty_write_input() {
    use portable_pty::{CommandBuilder, NativePtySystem, PtySize, PtySystem};
    use std::io::{Read, Write};

    let pty_system = NativePtySystem::default();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("failed to open PTY");

    // Use `cat` which echoes stdin to stdout.
    let cmd = CommandBuilder::new("cat");
    let mut child = pair.slave.spawn_command(cmd).expect("failed to spawn");
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().expect("reader");
    let mut writer = pair.master.take_writer().expect("writer");

    writer.write_all(b"test-input\n").expect("write");

    // Give it a moment to process.
    thread::sleep(Duration::from_millis(200));

    // Read while `cat` still holds the terminal: macOS throws away what the
    // master has not read yet once the last slave descriptor closes, so
    // ending `cat` first (a kill, or an end of input) would leave nothing to
    // read there.
    let mut output = vec![0u8; 4096];
    let n = reader.read(&mut output).unwrap_or(0);
    let _ = child.kill();
    let text = String::from_utf8_lossy(&output[..n]);

    // The output should contain our input echoed back.
    assert!(
        text.contains("test-input"),
        "Expected 'test-input' in output, got: {text}"
    );
}

/// Verify PTY resize doesn't panic.
#[test]
fn pty_resize() {
    use portable_pty::{NativePtySystem, PtySize, PtySystem};

    let pty_system = NativePtySystem::default();
    let pair = pty_system
        .openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("failed to open PTY");

    // Resize should not panic.
    pair.master
        .resize(PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .expect("resize should succeed");
}
