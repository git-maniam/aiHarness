use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum TerminalError {
    #[error("PTY error: {0}")]
    Pty(String),
    #[error("terminal session not found: {0}")]
    NotFound(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub struct PtySession {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    output_buffer: Arc<Mutex<Vec<u8>>>,
}

/// Manages persistent interactive PTY terminal sessions.
#[derive(Default)]
pub struct TerminalManager {
    sessions: Mutex<HashMap<String, PtySession>>,
}

impl TerminalManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn(&self, cwd: &Path, shell: Option<&str>) -> Result<String, TerminalError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 24,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Pty(e.to_string()))?;

        let shell_bin = shell.unwrap_or("sh");
        let mut cmd = CommandBuilder::new(shell_bin);
        cmd.cwd(cwd);

        let _child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| TerminalError::Pty(e.to_string()))?;

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| TerminalError::Pty(e.to_string()))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| TerminalError::Pty(e.to_string()))?;

        let output_buffer = Arc::new(Mutex::new(Vec::new()));
        let buf_clone = output_buffer.clone();
        std::thread::spawn(move || {
            let mut tmp = [0u8; 4096];
            loop {
                match reader.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if let Ok(mut guard) = buf_clone.lock() {
                            guard.extend_from_slice(&tmp[..n]);
                        }
                    }
                }
            }
        });

        let id = Uuid::new_v4().to_string();
        let mut guard = self.sessions.lock().expect("terminal lock");
        guard.insert(
            id.clone(),
            PtySession {
                master: pair.master,
                writer,
                output_buffer,
            },
        );
        Ok(id)
    }

    pub fn write(&self, id: &str, input: &str) -> Result<(), TerminalError> {
        let mut guard = self.sessions.lock().expect("terminal lock");
        let session = guard
            .get_mut(id)
            .ok_or_else(|| TerminalError::NotFound(id.to_string()))?;
        session.writer.write_all(input.as_bytes())?;
        session.writer.flush()?;
        Ok(())
    }

    pub fn resize(&self, id: &str, rows: u16, cols: u16) -> Result<(), TerminalError> {
        let guard = self.sessions.lock().expect("terminal lock");
        let session = guard
            .get(id)
            .ok_or_else(|| TerminalError::NotFound(id.to_string()))?;
        session
            .master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::Pty(e.to_string()))
    }

    pub fn drain_output(&self, id: &str) -> Result<String, TerminalError> {
        let guard = self.sessions.lock().expect("terminal lock");
        let session = guard
            .get(id)
            .ok_or_else(|| TerminalError::NotFound(id.to_string()))?;
        let mut buf = session.output_buffer.lock().expect("output lock");
        let text = String::from_utf8_lossy(&buf).to_string();
        buf.clear();
        Ok(text)
    }

    pub fn close(&self, id: &str) -> bool {
        let mut guard = self.sessions.lock().expect("terminal lock");
        guard.remove(id).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pty_session_echoes_and_closes() {
        let mgr = TerminalManager::new();
        let id = mgr.spawn(&std::env::temp_dir(), Some("sh")).expect("spawn");
        mgr.write(&id, "echo aih_pty_ok\n").expect("write");
        std::thread::sleep(std::time::Duration::from_millis(200));
        let out = mgr.drain_output(&id).expect("drain");
        assert!(out.contains("aih_pty_ok"));
        assert!(mgr.close(&id));
    }
}
