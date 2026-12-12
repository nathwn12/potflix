use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::win::NamedPipe;
use crate::{Opcode, read_frame, write_frame};

const PIPE_BUFFER_BYTES: u32 = 64 * 1024;

static SERVER_SEQ: AtomicU64 = AtomicU64::new(0);

pub struct FakeServer {
    pub base: String,
    pub suffix: i32,
    pub buffer_bytes: u32,
}

impl FakeServer {
    pub fn new(suffix: i32) -> FakeServer {
        FakeServer {
            base: format!(
                r"\\.\pipe\potflix-fake-{}-{}-{}-",
                std::process::id(),
                nanos(),
                SERVER_SEQ.fetch_add(1, Ordering::SeqCst)
            ),
            suffix,
            buffer_bytes: 0,
        }
    }

    pub fn name(&self) -> String {
        format!("{}{}", self.base, self.suffix)
    }

    pub fn accept(&self) -> io::Result<FakeConn> {
        let buf = if self.buffer_bytes == 0 {
            PIPE_BUFFER_BYTES
        } else {
            self.buffer_bytes
        };
        let pipe = NamedPipe::create_server(&self.name(), buf)?;
        Ok(FakeConn { pipe })
    }
}

pub struct FakeConn {
    pipe: NamedPipe,
}

impl FakeConn {
    pub fn read_frame(&self) -> io::Result<(Opcode, Vec<u8>)> {
        read_frame(&self.pipe)
    }

    pub fn write_frame(&self, op: Opcode, payload: &[u8]) -> io::Result<()> {
        write_frame(&self.pipe, op, payload)
    }

    pub fn close(&self) {
        self.pipe.close();
    }
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}
