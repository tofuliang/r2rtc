use std::io;
use std::io::Cursor;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::net::TcpStream;

use crate::limits::{HTTP_BODY_LIMIT, HTTP_READ_TIMEOUT};

const MAX_HEADER_BYTES: usize = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FramingError {
    Malformed,
    Timeout,
}

#[derive(Debug)]
pub(super) struct PreparedIo {
    prefix: Cursor<Vec<u8>>,
    stream: TcpStream,
}

pub(super) async fn prepare(
    mut stream: TcpStream,
) -> Result<PreparedIo, (FramingError, TcpStream)> {
    let mut prefix = Vec::with_capacity(MAX_HEADER_BYTES);
    let result = tokio::time::timeout(
        timeout_duration(),
        read_request_prefix(&mut stream, &mut prefix),
    )
    .await;
    match result {
        Ok(Ok(())) => Ok(PreparedIo {
            prefix: Cursor::new(prefix),
            stream,
        }),
        Ok(Err(error)) => Err((error, stream)),
        Err(_elapsed) => Err((FramingError::Timeout, stream)),
    }
}

async fn read_request_prefix(
    stream: &mut TcpStream,
    prefix: &mut Vec<u8>,
) -> Result<(), FramingError> {
    let header_end = loop {
        if prefix.len() == MAX_HEADER_BYTES {
            return Err(FramingError::Malformed);
        }
        let byte = stream.read_u8().await.map_err(map_read_error)?;
        prefix.push(byte);
        if prefix.ends_with(b"\r\n\r\n") {
            break prefix.len();
        }
    };
    let framing = parse_headers(prefix)?;
    if let Some(content_length) = framing.content_length
        && content_length <= body_limit()?
    {
        prefix.resize(
            header_end
                .checked_add(content_length)
                .ok_or(FramingError::Malformed)?,
            0,
        );
        stream
            .read_exact(
                prefix
                    .get_mut(header_end..)
                    .ok_or(FramingError::Malformed)?,
            )
            .await
            .map_err(map_read_error)?;
        tokio::task::yield_now().await;
        let mut trailing = [0_u8; 1];
        match stream.try_read(&mut trailing) {
            Ok(0) => {}
            Ok(_) => return Err(FramingError::Malformed),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(_error) => return Err(FramingError::Malformed),
        }
    }
    Ok(())
}

pub(super) async fn reject(mut stream: TcpStream, error: FramingError) -> io::Result<()> {
    let response = match error {
        FramingError::Malformed => {
            b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".as_slice()
        }
        FramingError::Timeout => {
            b"HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                .as_slice()
        }
    };
    stream.write_all(response).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Framing {
    content_length: Option<usize>,
}

fn parse_headers(headers: &[u8]) -> Result<Framing, FramingError> {
    let text = std::str::from_utf8(headers).map_err(|_error| FramingError::Malformed)?;
    let mut content_length = None;
    let mut transfer_encoding = false;
    for line in text.split("\r\n").skip(1) {
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or(FramingError::Malformed)?;
        let name = name.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") {
            transfer_encoding = true;
        } else if name.eq_ignore_ascii_case("content-length") {
            for raw in value.split(',') {
                let parsed = raw
                    .trim()
                    .parse::<usize>()
                    .map_err(|_error| FramingError::Malformed)?;
                if content_length.is_some_and(|current| current != parsed) {
                    return Err(FramingError::Malformed);
                }
                content_length = Some(parsed);
            }
        }
    }
    if transfer_encoding && content_length.is_some() {
        return Err(FramingError::Malformed);
    }
    Ok(Framing { content_length })
}

impl AsyncRead for PreparedIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let position = match usize::try_from(self.prefix.position()) {
            Ok(position) => position,
            Err(_error) => return Poll::Ready(Err(invalid_offset())),
        };
        let Some(remaining) = self.prefix.get_ref().get(position..) else {
            return Poll::Ready(Err(invalid_offset()));
        };
        if !remaining.is_empty() {
            let count = remaining.len().min(buffer.remaining());
            let Some(chunk) = remaining.get(..count) else {
                return Poll::Ready(Err(invalid_offset()));
            };
            buffer.put_slice(chunk);
            let Some(next_position) = position.checked_add(count) else {
                return Poll::Ready(Err(invalid_offset()));
            };
            let Ok(next_position) = u64::try_from(next_position) else {
                return Poll::Ready(Err(invalid_offset()));
            };
            self.prefix.set_position(next_position);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.stream).poll_read(context, buffer)
    }
}

impl AsyncWrite for PreparedIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<Result<usize, io::Error>> {
        Pin::new(&mut self.stream).poll_write(context, buffer)
    }

    fn poll_flush(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(context)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(context)
    }
}

fn map_read_error(_error: io::Error) -> FramingError {
    FramingError::Malformed
}

fn body_limit() -> Result<usize, FramingError> {
    usize::try_from(HTTP_BODY_LIMIT.get()).map_err(|_error| FramingError::Malformed)
}

const fn timeout_duration() -> Duration {
    Duration::from_millis(HTTP_READ_TIMEOUT.get())
}

fn invalid_offset() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "HTTP framing offset overflow")
}
