use std::fmt;
use std::pin::Pin;

use bytes::Bytes;
use futures_core::Stream;

use crate::Result;

/// A streaming sequence of bytes returned by a scanner.
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes>> + Send>>;

/// A document or page returned by a scanner backend.
///
/// The stream is consumed sequentially. The caller decides whether to write
/// it to disk, forward it to an API client or process it in another way.
pub struct DocumentStream {
    pub content_type: String,
    pub content_length: Option<u64>,
    pub stream: ByteStream,
}

impl fmt::Debug for DocumentStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DocumentStream")
            .field("content_type", &self.content_type)
            .field("content_length", &self.content_length)
            .finish_non_exhaustive()
    }
}
