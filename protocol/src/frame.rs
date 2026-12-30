//! Newline-delimited JSON frames with a hard size limit.

use std::io;

use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("message is larger than {0} bytes")]
    TooLarge(usize),
    #[error("connection closed inside a message")]
    Truncated,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads one frame at a time. Never buffers more than `max` bytes of one message.
///
/// [`FrameReader::next`] is cancel safe: a partial frame stays in the reader.
#[derive(Debug)]
pub struct FrameReader<R> {
    inner: R,
    partial: Vec<u8>,
    max: usize,
}

impl<R: AsyncBufRead + Unpin> FrameReader<R> {
    pub fn new(inner: R, max: usize) -> Self {
        Self {
            inner,
            partial: Vec::new(),
            max,
        }
    }

    /// Returns `None` when the peer closed the connection between two frames.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        loop {
            let available = match self.inner.fill_buf().await {
                Ok(available) => available,
                // A closed pipe reports an error instead of end of file.
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => &[],
                Err(e) => return Err(e.into()),
            };
            if available.is_empty() {
                return if self.partial.is_empty() {
                    Ok(None)
                } else {
                    Err(FrameError::Truncated)
                };
            }
            let newline = available.iter().position(|&b| b == b'\n');
            let content = newline.unwrap_or(available.len());
            if self.partial.len() + content > self.max {
                return Err(FrameError::TooLarge(self.max));
            }
            self.partial.extend_from_slice(&available[..content]);
            self.inner.consume(newline.map_or(content, |i| i + 1));
            if newline.is_some() {
                return Ok(Some(std::mem::take(&mut self.partial)));
            }
        }
    }
}

/// Writes `value` as one line of JSON.
pub async fn write_frame<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: serde::Serialize,
{
    let mut bytes = serde_json::to_vec(value)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn splits_frames_across_small_reads() {
        let input: &[u8] = b"one\ntwo\n\nthree\n";
        let reader = tokio::io::BufReader::with_capacity(2, input);
        let mut frames = FrameReader::new(reader, 5);
        for expected in ["one", "two", "", "three"] {
            assert_eq!(frames.next().await.unwrap().unwrap(), expected.as_bytes());
        }
        assert!(frames.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_oversized_and_truncated_frames() {
        let mut frames = FrameReader::new(&b"123456\n"[..], 5);
        assert!(matches!(frames.next().await, Err(FrameError::TooLarge(5))));
        let mut endless = FrameReader::new(tokio::io::BufReader::new(tokio::io::repeat(b'a')), 100);
        assert!(matches!(
            endless.next().await,
            Err(FrameError::TooLarge(100))
        ));
        let mut frames = FrameReader::new(&b"12"[..], 5);
        assert!(matches!(frames.next().await, Err(FrameError::Truncated)));
    }
}
