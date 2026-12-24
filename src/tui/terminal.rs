//! Terminal setup/teardown and flicker-free frame output.

use crate::tui::app::App;
use crate::tui::next::draw;
use anyhow::Result;
use crossterm::cursor::Show;
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::terminal::{
    BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate, EnterAlternateScreen,
    LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use crossterm::{execute, queue};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Collects everything written between two frames and hands it to `out` in a single write.
///
/// Ratatui's crossterm backend flushes several times per frame (every cursor command does),
/// so a plain `BufWriter` would still let a frame reach the terminal in pieces. `flush` is
/// therefore a no-op here and only [`FrameWriter::commit`] writes. Nothing is written on
/// drop either: a frame interrupted by a panic must not follow the restored terminal.
struct FrameWriter<W: Write>(Rc<RefCell<FrameBuf<W>>>);

struct FrameBuf<W> {
    out: W,
    buf: Vec<u8>,
}

impl<W: Write> Clone for FrameWriter<W> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<W: Write> FrameWriter<W> {
    fn new(out: W) -> Self {
        Self(Rc::new(RefCell::new(FrameBuf {
            out,
            buf: Vec::with_capacity(256 * 1024),
        })))
    }

    fn commit(&self) -> io::Result<()> {
        let mut inner = self.0.borrow_mut();
        let FrameBuf { out, buf } = &mut *inner;
        out.write_all(buf)?;
        buf.clear();
        out.flush()
    }
}

impl<W: Write> Write for FrameWriter<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().buf.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The real terminal. Raw mode and the alternate screen are left again on drop.
pub struct Screen {
    terminal: Terminal<CrosstermBackend<FrameWriter<io::Stdout>>>,
    writer: FrameWriter<io::Stdout>,
}

/// Whether a `Screen` currently owns the terminal (read by the panic hook).
static ACTIVE: AtomicBool = AtomicBool::new(false);

impl Screen {
    pub fn open() -> Result<Self> {
        install_panic_hook();
        enable_raw_mode()?;
        ACTIVE.store(true, Ordering::SeqCst);
        let writer = FrameWriter::new(io::stdout());
        let opened = execute!(
            io::stdout(),
            EnterAlternateScreen,
            Clear(ClearType::All),
            EnableMouseCapture,
            EnableBracketedPaste
        )
        .and_then(|()| Terminal::new(CrosstermBackend::new(writer.clone())));
        match opened {
            Ok(terminal) => Ok(Self { terminal, writer }),
            Err(e) => {
                restore();
                Err(e.into())
            }
        }
    }

    /// Draw one frame as a single synchronized write.
    pub fn draw(&mut self, app: &mut App) -> Result<()> {
        if let Some(text) = app.clipboard.take() {
            // OSC 52, which also works over SSH. Terminals without it ignore it.
            write!(self.writer, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
        }
        queue!(self.writer, BeginSynchronizedUpdate)?;
        self.terminal.draw(|f| draw(f, app))?;
        queue!(self.writer, EndSynchronizedUpdate)?;
        self.writer.commit()?;
        Ok(())
    }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let byte = |i: usize| u32::from(chunk.get(i).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for i in 0..4 {
            text.push(if i <= chunk.len() {
                DIGITS[(bits >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    text
}

impl Drop for Screen {
    fn drop(&mut self) {
        restore();
    }
}

fn restore() {
    if ACTIVE.swap(false, Ordering::SeqCst) {
        let _ = execute!(
            io::stdout(),
            EndSynchronizedUpdate,
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show
        );
        let _ = disable_raw_mode();
    }
}

/// Restore the terminal before a UI-thread panic is reported. Panics on other threads (a
/// parser choking in a background load, a proxy task) stay silent while the UI is up: it
/// keeps running, and a backtrace would be printed right across it.
fn install_panic_hook() {
    let ui_thread = std::thread::current().id();
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if ACTIVE.load(Ordering::SeqCst) {
            if std::thread::current().id() != ui_thread {
                return;
            }
            restore();
        }
        default_hook(info);
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Sink(Rc<RefCell<Vec<Vec<u8>>>>);

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.borrow_mut().push(bytes.to_vec());
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn base64_pads() {
        let cases = [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("é?>", "w6k/Pg=="),
        ];
        for (text, want) in cases {
            assert_eq!(base64(text.as_bytes()), want);
        }
    }

    #[test]
    fn frame_reaches_the_terminal_in_one_write_despite_inner_flushes() {
        let sink = Sink::default();
        let mut writer = FrameWriter::new(sink.clone());
        writer.write_all(b"a").unwrap();
        writer.flush().unwrap();
        writer.write_all(b"b").unwrap();
        assert!(sink.0.borrow().is_empty());
        writer.commit().unwrap();
        assert_eq!(*sink.0.borrow(), [b"ab".to_vec()]);

        // An abandoned frame is never written.
        writer.write_all(b"half").unwrap();
        drop(writer);
        assert_eq!(sink.0.borrow().len(), 1);
    }
}
