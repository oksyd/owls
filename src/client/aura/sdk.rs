//! Bounded OpenRGB SDK v3. This is the indexed protocol with brightness
//! fields and without segments. Do not mix layouts from newer revisions.
//! https://github.com/CalcProgrammer1/OpenRGB/blob/master/Documentation/OpenRGBSDK.md
use super::board::Board;
use super::{CHANGED, UNSUPPORTED};
use crate::core::Failure;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const VERSION: u32 = 3;
const GET_COUNT: u32 = 0;
const GET_DEVICE: u32 = 1;
const NEGOTIATE: u32 = 40;
const CLIENT_NAME: u32 = 50;
const LIST_CHANGED: u32 = 100;
const UPDATE_MODE: u32 = 1101;
const MAX_FRAME: usize = 512 * 1024;
const MAX_CONTROLLERS: u32 = 32;
// Length, type, six empty NUL-terminated strings, mode index and four counts.
const MIN_DEVICE: usize = 8 + 6 * 3 + 4 + 4 * 2;

pub(super) fn malformed() -> Failure {
    Failure::new(8, "Invalid or oversized OpenRGB SDK response")
}

pub(super) fn disconnected(_: std::io::Error) -> Failure {
    Failure::new(
        8,
        "Cannot reach the local OpenRGB SDK server on 127.0.0.1:6742",
    )
}

pub(super) struct Sdk<S> {
    io: S,
    remaining: usize,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Sdk<S> {
    pub(super) async fn open(io: S) -> Result<Self, Failure> {
        let mut sdk = Self {
            io,
            remaining: 8 * 1024 * 1024,
        };
        if sdk.number(NEGOTIATE, &VERSION.to_le_bytes()).await? < VERSION {
            return Err(Failure::new(
                3,
                "OpenRGB SDK protocol 3 or later is required",
            ));
        }
        sdk.send(0, CLIENT_NAME, b"Owls\0").await?;
        Ok(sdk)
    }

    async fn send(&mut self, id: u32, code: u32, body: &[u8]) -> Result<(), Failure> {
        let mut packet = Vec::with_capacity(16 + body.len());
        packet.extend_from_slice(b"ORGB");
        for word in [id, code, body.len() as u32] {
            packet.extend_from_slice(&word.to_le_bytes());
        }
        packet.extend_from_slice(body);
        self.io.write_all(&packet).await.map_err(disconnected)
    }

    async fn query(&mut self, id: u32, code: u32, body: &[u8]) -> Result<Vec<u8>, Failure> {
        self.send(id, code, body).await?;
        let mut header = [0; 16];
        self.io
            .read_exact(&mut header)
            .await
            .map_err(disconnected)?;
        let word = |offset| u32::from_le_bytes(header[offset..offset + 4].try_into().unwrap());
        if &header[..4] != b"ORGB" {
            return Err(malformed());
        }
        if word(8) == LIST_CHANGED {
            return Err(Failure::new(6, CHANGED));
        }
        let size = word(12) as usize;
        let valid_size = match code {
            GET_DEVICE => (MIN_DEVICE..=MAX_FRAME).contains(&size),
            _ => size == 4,
        };
        if word(4) != id || word(8) != code || !valid_size {
            return Err(malformed());
        }
        self.remaining = self.remaining.checked_sub(size).ok_or_else(malformed)?;
        let mut bytes = vec![0; size];
        self.io.read_exact(&mut bytes).await.map_err(disconnected)?;
        Ok(bytes)
    }

    async fn number(&mut self, code: u32, body: &[u8]) -> Result<u32, Failure> {
        let bytes = self.query(0, code, body).await?;
        Ok(u32::from_le_bytes(
            bytes.try_into().map_err(|_| malformed())?,
        ))
    }

    /// Re-enumerate all motherboard candidates. On a commit, read the
    /// previously selected index last so the write follows its fresh binding.
    pub(super) async fn inspect(
        &mut self,
        model: &str,
        last: Option<u32>,
    ) -> Result<Board, Failure> {
        let count = self.number(GET_COUNT, &[]).await?;
        if count > MAX_CONTROLLERS {
            return Err(malformed());
        }
        if last.is_some_and(|index| index >= count) {
            return Err(Failure::new(6, CHANGED));
        }
        let mut found = None;
        for id in (0..count).filter(|i| Some(*i) != last).chain(last) {
            let description = self.query(id, GET_DEVICE, &VERSION.to_le_bytes()).await?;
            if let Some(board) = Board::parse(id, count, &description, model)?
                && found.replace(board).is_some()
            {
                return Err(Failure::new(6, "Multiple OpenRGB motherboard controllers"));
            }
        }
        found.ok_or_else(|| Failure::new(3, UNSUPPORTED))
    }

    pub(super) async fn update(&mut self, board: &Board) -> Result<(), Failure> {
        // v3 has no acknowledgement. The caller must perform a new inspection.
        self.send(board.id, UPDATE_MODE, &board.payload()).await
    }
}
