//! CRC32 verification, directory traversal, and resumable writes for Sidecar file transfers.

pub mod browser;

use std::io::{self, Seek, SeekFrom, Write};

pub use kfr_protocol::extensions::sidecar::{
    FileOfferDescriptor, FileTransferChunk, FileTransferDescriptor, FileTransferResume,
};
use thiserror::Error;

// Limit the allocation driven by a peer's transfer descriptor.
const MAX_BITMAP_BYTES: u64 = 1024 * 1024;
const CRC32_TABLE: [u32; 256] = crc32_table();

const fn crc32_table() -> [u32; 256] {
    let mut table = [0; 256];
    let mut index = 0;
    while index < table.len() {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 0 {
                crc >> 1
            } else {
                (crc >> 1) ^ 0xedb8_8320
            };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

/// IEEE 802.3 CRC32 of a chunk's content bytes.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for &byte in data {
        let index = ((crc as u8) ^ byte) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[index];
    }
    !crc
}

#[derive(Debug, Error)]
pub enum TransferError {
    #[error("chunk size must be nonzero")]
    InvalidChunkSize,
    #[error("transfer has too many chunks for its resume bitmap")]
    TooManyChunks,
    #[error("resume checkpoint belongs to a different transfer")]
    DescriptorMismatch,
    #[error("resume bitmap length or padding is invalid")]
    InvalidBitmap,
    #[error("chunk offset {0} is out of bounds or misaligned")]
    InvalidOffset(u64),
    #[error("chunk length is {actual}, expected {expected}")]
    InvalidLength { expected: u64, actual: usize },
    #[error("chunk CRC32 mismatch at offset {0}")]
    ChecksumMismatch(u64),
    #[error("could not write file chunk: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkStatus {
    Written,
    AlreadyWritten,
}

#[derive(Debug)]
pub struct FileTransfer {
    descriptor: FileTransferDescriptor,
    bitmap: Vec<u8>,
    chunk_count: usize,
    written_chunks: usize,
}

impl FileTransfer {
    pub fn new(descriptor: FileTransferDescriptor) -> Result<Self, TransferError> {
        let (chunk_count, bitmap_bytes) = Self::layout(&descriptor)?;
        Ok(Self {
            descriptor,
            bitmap: vec![0; bitmap_bytes],
            chunk_count,
            written_chunks: 0,
        })
    }

    /// Resumes from a checkpoint previously produced for the same destination.
    /// The caller must ensure the marked chunks are still present on disk.
    pub fn resume(
        descriptor: FileTransferDescriptor,
        checkpoint: FileTransferResume,
    ) -> Result<Self, TransferError> {
        if descriptor != checkpoint.descriptor {
            return Err(TransferError::DescriptorMismatch);
        }
        let (chunk_count, bitmap_bytes) = Self::layout(&descriptor)?;
        let bitmap = checkpoint.bitmap;
        let tail_bits = chunk_count % 8;
        if bitmap.len() != bitmap_bytes
            || (tail_bits != 0 && bitmap[bitmap_bytes - 1] >> tail_bits != 0)
        {
            return Err(TransferError::InvalidBitmap);
        }
        let written_chunks = bitmap.iter().map(|byte| byte.count_ones() as usize).sum();
        Ok(Self {
            descriptor,
            bitmap,
            chunk_count,
            written_chunks,
        })
    }

    fn layout(descriptor: &FileTransferDescriptor) -> Result<(usize, usize), TransferError> {
        if descriptor.chunk_size == 0 {
            return Err(TransferError::InvalidChunkSize);
        }
        let chunks = descriptor
            .size_bytes
            .div_ceil(u64::from(descriptor.chunk_size));
        let bytes = chunks.div_ceil(8);
        if bytes > MAX_BITMAP_BYTES {
            return Err(TransferError::TooManyChunks);
        }
        Ok((chunks as usize, bytes as usize))
    }

    pub fn descriptor(&self) -> &FileTransferDescriptor {
        &self.descriptor
    }

    pub fn is_complete(&self) -> bool {
        self.written_chunks == self.chunk_count
    }

    pub fn missing_offsets(&self) -> impl Iterator<Item = u64> + '_ {
        (0..self.chunk_count)
            .filter(|&index| !self.contains(index))
            .map(|index| index as u64 * u64::from(self.descriptor.chunk_size))
    }

    /// Snapshot the verified writes. Flush the destination before persisting
    /// this checkpoint if it will be used after a restart.
    pub fn checkpoint(&self) -> FileTransferResume {
        FileTransferResume {
            descriptor: self.descriptor.clone(),
            bitmap: self.bitmap.clone(),
        }
    }

    /// Verifies a chunk before seeking or writing. A failed write leaves its
    /// bit unset so the entire chunk can be retried at the same offset.
    pub fn write_chunk(
        &mut self,
        output: &mut (impl Write + Seek),
        chunk: &FileTransferChunk,
    ) -> Result<ChunkStatus, TransferError> {
        let chunk_size = u64::from(self.descriptor.chunk_size);
        if chunk.offset >= self.descriptor.size_bytes || !chunk.offset.is_multiple_of(chunk_size) {
            return Err(TransferError::InvalidOffset(chunk.offset));
        }
        let expected = chunk_size.min(self.descriptor.size_bytes - chunk.offset);
        if chunk.data.len() as u64 != expected {
            return Err(TransferError::InvalidLength {
                expected,
                actual: chunk.data.len(),
            });
        }
        if crc32(&chunk.data) != chunk.crc32 {
            return Err(TransferError::ChecksumMismatch(chunk.offset));
        }

        let index = (chunk.offset / chunk_size) as usize;
        if self.contains(index) {
            return Ok(ChunkStatus::AlreadyWritten);
        }
        output.seek(SeekFrom::Start(chunk.offset))?;
        output.write_all(&chunk.data)?;
        self.bitmap[index / 8] |= 1 << (index % 8);
        self.written_chunks += 1;
        Ok(ChunkStatus::Written)
    }

    fn contains(&self, index: usize) -> bool {
        self.bitmap[index / 8] & (1 << (index % 8)) != 0
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use kfr_protocol::extensions::sidecar::FilePullRequest;

    use super::*;

    fn descriptor(size_bytes: u64, chunk_size: u32) -> FileTransferDescriptor {
        FileTransferDescriptor {
            pull: FilePullRequest {
                session_token: "session".into(),
                revision: 3,
                file_id: 7,
                attempt_id: 1,
            },
            size_bytes,
            chunk_size,
        }
    }

    fn chunk(offset: u64, data: &[u8]) -> FileTransferChunk {
        FileTransferChunk {
            offset,
            crc32: crc32(data),
            data: data.to_vec(),
        }
    }

    #[test]
    fn crc32_matches_ieee_reference_vectors() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414f_a339
        );
        assert_eq!(crc32(&[0, 255, 0, 255]), 0xb2de_047c);
    }

    #[test]
    fn verifies_out_of_order_chunks_and_resumes_with_final_short_chunk() {
        let layout = descriptor(18, 2);
        let mut transfer = FileTransfer::new(layout.clone()).unwrap();
        let mut output = Cursor::new(Vec::new());
        assert_eq!(
            transfer
                .write_chunk(&mut output, &chunk(16, b"ij"))
                .unwrap(),
            ChunkStatus::Written
        );
        assert_eq!(
            transfer.write_chunk(&mut output, &chunk(0, b"ab")).unwrap(),
            ChunkStatus::Written
        );
        assert_eq!(
            transfer
                .write_chunk(&mut output, &chunk(16, b"ij"))
                .unwrap(),
            ChunkStatus::AlreadyWritten
        );
        let checkpoint = transfer.checkpoint();
        assert_eq!(checkpoint.bitmap, [0b1, 0b1]);
        let mut transfer = FileTransfer::resume(layout, checkpoint).unwrap();
        assert_eq!(
            transfer.missing_offsets().collect::<Vec<_>>(),
            [2, 4, 6, 8, 10, 12, 14]
        );
        assert!(!transfer.is_complete());
        for (index, data) in b"cdefghklmnopqr".as_chunks::<2>().0.iter().enumerate() {
            transfer
                .write_chunk(&mut output, &chunk((index as u64 + 1) * 2, data))
                .unwrap();
        }
        assert!(transfer.is_complete());
        assert_eq!(transfer.missing_offsets().next(), None);
        assert_eq!(output.into_inner(), b"abcdefghklmnopqrij");

        let mut transfer = FileTransfer::new(descriptor(5, 3)).unwrap();
        let mut output = Cursor::new(Vec::new());
        transfer.write_chunk(&mut output, &chunk(3, b"de")).unwrap();
        transfer
            .write_chunk(&mut output, &chunk(0, b"abc"))
            .unwrap();
        assert!(transfer.is_complete());
        assert_eq!(output.into_inner(), b"abcde");
    }

    #[test]
    fn invalid_chunks_leave_the_destination_and_bitmap_unchanged() {
        let mut transfer = FileTransfer::new(descriptor(5, 3)).unwrap();
        let mut output = Cursor::new(Vec::new());
        let mut corrupt = chunk(0, b"abc");
        corrupt.data[0] ^= 1;
        assert!(matches!(
            transfer.write_chunk(&mut output, &corrupt),
            Err(TransferError::ChecksumMismatch(0))
        ));
        assert!(matches!(
            transfer.write_chunk(&mut output, &chunk(1, b"abc")),
            Err(TransferError::InvalidOffset(1))
        ));
        assert!(matches!(
            transfer.write_chunk(&mut output, &chunk(5, b"")),
            Err(TransferError::InvalidOffset(5))
        ));
        assert!(matches!(
            transfer.write_chunk(&mut output, &chunk(3, b"def")),
            Err(TransferError::InvalidLength {
                expected: 2,
                actual: 3
            })
        ));
        assert!(output.get_ref().is_empty());
        assert_eq!(transfer.checkpoint().bitmap, [0]);
    }

    #[test]
    fn validates_resume_binding_padding_and_allocation() {
        let layout = descriptor(18, 2);
        let mut checkpoint = FileTransfer::new(layout.clone()).unwrap().checkpoint();
        checkpoint.descriptor.pull.revision += 1;
        assert!(matches!(
            FileTransfer::resume(layout.clone(), checkpoint.clone()),
            Err(TransferError::DescriptorMismatch)
        ));
        checkpoint.descriptor = layout.clone();
        for bitmap in [vec![0], vec![0, 0, 0], vec![0, 0b10]] {
            checkpoint.bitmap = bitmap;
            assert!(matches!(
                FileTransfer::resume(layout.clone(), checkpoint.clone()),
                Err(TransferError::InvalidBitmap)
            ));
        }
        assert!(matches!(
            FileTransfer::new(descriptor(5, 0)),
            Err(TransferError::InvalidChunkSize)
        ));
        assert!(matches!(
            FileTransfer::new(descriptor(u64::MAX, 1)),
            Err(TransferError::TooManyChunks)
        ));
        let empty = FileTransfer::new(descriptor(0, 3)).unwrap();
        assert!(empty.is_complete());
        assert!(empty.checkpoint().bitmap.is_empty());
        let resumed = FileTransfer::resume(empty.descriptor().clone(), empty.checkpoint()).unwrap();
        assert!(resumed.is_complete());
    }

    #[test]
    fn partial_write_is_retried_from_original_offset() {
        struct ShortWriter {
            output: Cursor<Vec<u8>>,
            budget: usize,
        }

        impl Write for ShortWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let size = bytes.len().min(self.budget);
                self.budget -= size;
                self.output.write(&bytes[..size])
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        impl Seek for ShortWriter {
            fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
                self.output.seek(position)
            }
        }

        let mut output = ShortWriter {
            output: Cursor::new(Vec::new()),
            budget: 1,
        };
        let mut transfer = FileTransfer::new(descriptor(3, 3)).unwrap();
        let chunk = chunk(0, b"abc");
        assert!(matches!(
            transfer.write_chunk(&mut output, &chunk),
            Err(TransferError::Io(_))
        ));
        assert_eq!(output.output.get_ref(), b"a");
        assert_eq!(transfer.checkpoint().bitmap, [0]);
        output.budget = 3;
        assert_eq!(
            transfer.write_chunk(&mut output, &chunk).unwrap(),
            ChunkStatus::Written
        );
        assert_eq!(output.output.into_inner(), b"abc");
        assert!(transfer.is_complete());
    }
}
