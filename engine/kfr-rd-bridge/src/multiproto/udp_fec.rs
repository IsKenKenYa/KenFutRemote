use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    net::UdpSocket,
    time::{Duration, Instant},
};

use super::{
    TransportTier,
    pacer::Pacer,
    rs_fec::{FecError, MAX_DATA_SHARDS, MAX_PARITY_SHARDS, RecoveryCounter, ReedSolomon},
};

pub const MAGIC: [u8; 4] = *b"KFRF";
pub const VERSION: u8 = 1;
pub const SESSION_TOKEN_LEN: usize = 16;
pub const HEADER_LEN: usize = 35;
pub const MAX_DATAGRAM_LEN: usize = 65_507;
pub type SessionToken = [u8; SESSION_TOKEN_LEN];
const KEYFRAME: u8 = 1;
const END_OF_FRAME: u8 = 2;
const FRAME_LEN_SIZE: usize = size_of::<u32>();
const FRAME_WINDOW: u64 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DatagramError {
    InvalidDatagram,
    WrongSession,
    FrameTooLarge,
    Fec(FecError),
}

impl From<FecError> for DatagramError {
    fn from(error: FecError) -> Self {
        Self::Fec(error)
    }
}

/// 已连接的 UDP socket 既可指向对端，也可指向使用相同 token 的中转服务。
/// 调用方负责协商 token，以及为视频内容提供加密和认证。
pub struct VideoDatagrams {
    socket: UdpSocket,
    token: SessionToken,
    datagram_len: usize,
    pacer: Pacer,
    reassembler: FrameReassembler,
    receive_buffer: Vec<u8>,
}

impl VideoDatagrams {
    pub fn new(
        socket: UdpSocket,
        token: SessionToken,
        tier: TransportTier,
        datagram_len: usize,
        stale_after: Duration,
    ) -> io::Result<Self> {
        if !(HEADER_LEN + FRAME_LEN_SIZE..=MAX_DATAGRAM_LEN).contains(&datagram_len) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid UDP datagram size",
            ));
        }
        socket.peer_addr()?;
        socket.set_nonblocking(true)?;
        let mut pacer = Pacer::default();
        pacer.set_unpaced(tier.unpaced());
        Ok(Self {
            socket,
            token,
            datagram_len,
            pacer,
            reassembler: FrameReassembler::new(token, stale_after),
            receive_buffer: vec![0; MAX_DATAGRAM_LEN],
        })
    }

    pub fn queue_frame(
        &mut self,
        now: Instant,
        frame: &VideoFrame,
        parity_shards: usize,
        target_bps: u64,
        frame_interval: Duration,
    ) -> Result<(), DatagramError> {
        let packets = packetize(
            &self.token,
            frame.frame_id,
            frame.keyframe,
            &frame.payload,
            parity_shards,
            self.datagram_len,
        )?;
        self.pacer
            .push_frame(now, packets, target_bps, frame_interval);
        Ok(())
    }

    pub fn send_due(&mut self, now: Instant) -> io::Result<usize> {
        let mut sent = 0;
        while let Some(packet) = self.pacer.poll(now) {
            self.socket.send(&packet)?;
            sent += 1;
        }
        Ok(sent)
    }

    pub fn poll_timeout(&self) -> Option<Instant> {
        self.pacer.poll_timeout()
    }

    pub fn receive(&mut self, now: Instant) -> io::Result<Option<VideoFrame>> {
        for _ in 0..MAX_DATA_SHARDS + MAX_PARITY_SHARDS {
            match self.socket.recv(&mut self.receive_buffer) {
                Ok(size) => {
                    let frame = self
                        .reassembler
                        .push(now, &self.receive_buffer[..size])
                        .map_err(|error| {
                            io::Error::new(io::ErrorKind::InvalidData, format!("{error:?}"))
                        })?;
                    if frame.is_some() {
                        return Ok(frame);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    self.reassembler.expire(now);
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }

    pub fn stats(&self) -> FecStats {
        self.reassembler.stats()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FecStats {
    pub fec_recovery_rate: f64,
    pub frames_completed: u64,
    pub frames_recovered: u64,
    pub frames_dropped: u64,
}

#[derive(Debug, Eq, PartialEq)]
pub struct VideoFrame {
    pub frame_id: u64,
    pub keyframe: bool,
    pub payload: Vec<u8>,
}

struct Header {
    frame_id: u64,
    shard_idx: usize,
    data_shards: usize,
    parity_shards: usize,
    flags: u8,
}

/// 多字节字段按网络字节序编码。源分片和校验分片等长，帧前缀记录去除填充后的长度。
pub fn packetize(
    token: &SessionToken,
    frame_id: u64,
    keyframe: bool,
    frame: &[u8],
    parity_shards: usize,
    datagram_len: usize,
) -> Result<Vec<Vec<u8>>, DatagramError> {
    if !(HEADER_LEN + FRAME_LEN_SIZE..=MAX_DATAGRAM_LEN).contains(&datagram_len) || frame.is_empty()
    {
        return Err(DatagramError::InvalidDatagram);
    }
    let capacity = datagram_len - HEADER_LEN;
    if frame.len() > capacity * MAX_DATA_SHARDS - FRAME_LEN_SIZE {
        return Err(DatagramError::FrameTooLarge);
    }
    let frame_len = frame.len() + FRAME_LEN_SIZE;
    let data_shards = frame_len.div_ceil(capacity);
    let size = frame_len.div_ceil(data_shards);
    let codec = ReedSolomon::new(data_shards, parity_shards)?;
    let mut bytes = Vec::with_capacity(data_shards * size);
    bytes.extend_from_slice(&(frame.len() as u32).to_be_bytes());
    bytes.extend_from_slice(frame);
    bytes.resize(data_shards * size, 0);
    let mut shards: Vec<_> = bytes.chunks_exact(size).map(<[u8]>::to_vec).collect();
    shards.extend(codec.encode(&shards)?);
    let count = shards.len();
    Ok(shards
        .into_iter()
        .enumerate()
        .map(|(index, payload)| {
            let mut packet = Vec::with_capacity(HEADER_LEN + size);
            packet.extend_from_slice(&MAGIC);
            packet.push(VERSION);
            packet.extend_from_slice(token);
            packet.extend_from_slice(&frame_id.to_be_bytes());
            packet.extend_from_slice(&[index as u8, data_shards as u8, parity_shards as u8]);
            packet.extend_from_slice(&(size as u16).to_be_bytes());
            packet
                .push(u8::from(keyframe) * KEYFRAME | u8::from(index + 1 == count) * END_OF_FRAME);
            packet.extend_from_slice(&payload);
            packet
        })
        .collect())
}

/// The relay can read the session token without parsing video metadata.
pub fn session_token(packet: &[u8]) -> Result<&SessionToken, DatagramError> {
    if packet.len() < HEADER_LEN
        || packet.len() > MAX_DATAGRAM_LEN
        || packet[..4] != MAGIC
        || packet[4] != VERSION
    {
        return Err(DatagramError::InvalidDatagram);
    }
    packet[5..21]
        .try_into()
        .map_err(|_| DatagramError::InvalidDatagram)
}

pub struct FrameReassembler {
    token: SessionToken,
    stale_after: Duration,
    highest_id: u64,
    pending: BTreeMap<u64, PendingFrame>,
    retired: BTreeSet<u64>,
    stats: FecStats,
    recovery: RecoveryCounter,
}

impl FrameReassembler {
    pub fn new(token: SessionToken, stale_after: Duration) -> Self {
        Self {
            token,
            stale_after,
            highest_id: 0,
            pending: BTreeMap::new(),
            retired: BTreeSet::new(),
            stats: FecStats::default(),
            recovery: RecoveryCounter::default(),
        }
    }

    pub fn stats(&self) -> FecStats {
        FecStats {
            fec_recovery_rate: self.recovery.rate(),
            ..self.stats
        }
    }

    pub fn expire(&mut self, now: Instant) {
        let oldest = self.highest_id.saturating_sub(FRAME_WINDOW - 1);
        self.pending.retain(|&id, pending| {
            if id >= oldest && now.saturating_duration_since(pending.arrival) < self.stale_after {
                return true;
            }
            self.retired.insert(id);
            self.stats.frames_dropped += 1;
            self.recovery.record(pending.missing_data(), 0);
            false
        });
        self.retired.retain(|id| *id >= oldest);
    }

    pub fn push(
        &mut self,
        now: Instant,
        packet: &[u8],
    ) -> Result<Option<VideoFrame>, DatagramError> {
        if session_token(packet)? != &self.token {
            return Err(DatagramError::WrongSession);
        }
        let (header, payload) = parse_header(packet)?;
        self.highest_id = self.highest_id.max(header.frame_id);
        self.expire(now);
        if self.highest_id - header.frame_id >= FRAME_WINDOW
            || self.retired.contains(&header.frame_id)
        {
            return Ok(None);
        }
        let pending = self
            .pending
            .entry(header.frame_id)
            .or_insert_with(|| PendingFrame::new(now, &header, payload.len()));
        if pending.keyframe != (header.flags & KEYFRAME != 0)
            || pending.size != payload.len()
            || pending.data != header.data_shards
            || pending.shards.len() != header.data_shards + header.parity_shards
        {
            return Err(DatagramError::InvalidDatagram);
        }
        if pending.shards[header.shard_idx].is_some() {
            return Ok(None);
        }
        pending.shards[header.shard_idx] = Some(payload.to_vec());
        pending.received += 1;
        if pending.received < pending.data {
            return Ok(None);
        }
        let pending = self
            .pending
            .remove(&header.frame_id)
            .ok_or(DatagramError::InvalidDatagram)?;
        self.retired.insert(header.frame_id);
        let missing = pending.missing_data();
        match pending.finish(header.frame_id) {
            Ok(frame) => {
                self.stats.frames_completed += 1;
                self.stats.frames_recovered += u64::from(missing != 0);
                self.recovery.record(missing, missing);
                Ok(Some(frame))
            }
            Err(error) => {
                self.stats.frames_dropped += 1;
                self.recovery.record(missing, 0);
                Err(error)
            }
        }
    }
}

struct PendingFrame {
    arrival: Instant,
    shards: Vec<Option<Vec<u8>>>,
    data: usize,
    size: usize,
    received: usize,
    keyframe: bool,
}

impl PendingFrame {
    fn new(arrival: Instant, header: &Header, size: usize) -> Self {
        Self {
            arrival,
            shards: vec![None; header.data_shards + header.parity_shards],
            data: header.data_shards,
            size,
            received: 0,
            keyframe: header.flags & KEYFRAME != 0,
        }
    }

    fn missing_data(&self) -> usize {
        self.shards[..self.data]
            .iter()
            .filter(|shard| shard.is_none())
            .count()
    }

    fn finish(mut self, frame_id: u64) -> Result<VideoFrame, DatagramError> {
        ReedSolomon::new(self.data, self.shards.len() - self.data)?.recover(&mut self.shards)?;
        let mut bytes = Vec::with_capacity(self.data * self.size);
        for shard in self.shards.into_iter().take(self.data).flatten() {
            bytes.extend_from_slice(&shard);
        }
        let length = bytes
            .get(..FRAME_LEN_SIZE)
            .and_then(|bytes| bytes.try_into().ok())
            .map(u32::from_be_bytes)
            .ok_or(DatagramError::InvalidDatagram)? as usize;
        if length == 0 || length > bytes.len() - FRAME_LEN_SIZE {
            return Err(DatagramError::InvalidDatagram);
        }
        bytes.drain(..FRAME_LEN_SIZE);
        bytes.truncate(length);
        Ok(VideoFrame {
            frame_id,
            keyframe: self.keyframe,
            payload: bytes,
        })
    }
}

fn parse_header(packet: &[u8]) -> Result<(Header, &[u8]), DatagramError> {
    let frame_id = u64::from_be_bytes(
        packet[21..29]
            .try_into()
            .map_err(|_| DatagramError::InvalidDatagram)?,
    );
    let header = Header {
        frame_id,
        shard_idx: packet[29].into(),
        data_shards: packet[30].into(),
        parity_shards: packet[31].into(),
        flags: packet[34],
    };
    let size = usize::from(u16::from_be_bytes([packet[32], packet[33]]));
    let count = header.data_shards + header.parity_shards;
    ReedSolomon::new(header.data_shards, header.parity_shards)?;
    if header.shard_idx >= count
        || size == 0
        || packet.len() != HEADER_LEN + size
        || header.flags & !(KEYFRAME | END_OF_FRAME) != 0
        || (header.flags & END_OF_FRAME != 0) != (header.shard_idx + 1 == count)
    {
        return Err(DatagramError::InvalidDatagram);
    }
    Ok((header, &packet[HEADER_LEN..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_datagram_transport_sends_unpaced_frames() {
        let first = UdpSocket::bind("127.0.0.1:0").unwrap();
        let second = UdpSocket::bind("127.0.0.1:0").unwrap();
        first.connect(second.local_addr().unwrap()).unwrap();
        second.connect(first.local_addr().unwrap()).unwrap();
        let token = [3; SESSION_TOKEN_LEN];
        let expiry = Duration::from_millis(50);
        let mut sender =
            VideoDatagrams::new(first, token, TransportTier::UsbWired, 1_200, expiry).unwrap();
        let mut receiver =
            VideoDatagrams::new(second, token, TransportTier::UsbWired, 1_200, expiry).unwrap();
        let frame = VideoFrame {
            frame_id: 1,
            keyframe: false,
            payload: vec![42; 2_000],
        };
        let now = Instant::now();
        sender
            .queue_frame(now, &frame, 1, 500_000_000, Duration::from_millis(16))
            .unwrap();
        assert_eq!(sender.send_due(now).unwrap(), 3);
        assert!(sender.poll_timeout().is_none());
        let deadline = Instant::now() + Duration::from_secs(1);
        let received = loop {
            if let Some(frame) = receiver.receive(Instant::now()).unwrap() {
                break frame;
            }
            assert!(
                Instant::now() < deadline,
                "loopback datagrams did not arrive"
            );
            std::thread::yield_now();
        };
        assert_eq!(received, frame);
        assert!(receiver.receive(now).unwrap().is_none());
        assert_eq!(
            receiver.stats(),
            FecStats {
                frames_completed: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn loopback_recovers_out_of_order_frame_before_an_incomplete_frame() {
        use std::net::UdpSocket;

        let recv = UdpSocket::bind("127.0.0.1:0").unwrap();
        recv.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let send = UdpSocket::bind("127.0.0.1:0").unwrap();
        send.connect(recv.local_addr().unwrap()).unwrap();
        let now = Instant::now();
        let token = [7; SESSION_TOKEN_LEN];
        let bytes = (0..2_101).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let incomplete = packetize(&token, 70, false, &bytes, 1, 1_200).unwrap();
        let complete = packetize(&token, 71, true, &bytes, 1, 1_200).unwrap();
        let mut recv_buffer = [0; 1_200];
        let mut reassembler = FrameReassembler::new(token, Duration::from_millis(50));
        let mut frames = Vec::new();
        for packet in [
            &incomplete[0],
            &complete[2],
            &complete[2],
            &complete[0],
            &complete[1],
        ] {
            send.send(packet).unwrap();
            let used = recv.recv(&mut recv_buffer).unwrap();
            frames.extend(reassembler.push(now, &recv_buffer[..used]).unwrap());
        }
        assert_eq!(
            frames,
            [VideoFrame {
                frame_id: 71,
                keyframe: true,
                payload: bytes
            }]
        );
        reassembler.expire(now + Duration::from_millis(50));
        assert_eq!(
            reassembler.stats(),
            FecStats {
                fec_recovery_rate: 0.5,
                frames_completed: 1,
                frames_recovered: 1,
                frames_dropped: 1,
            }
        );
        assert_eq!(reassembler.push(now, &incomplete[1]).unwrap(), None);
    }

    #[test]
    fn recovers_two_missing_data_packets_on_parity_arrival() {
        let token = [7; SESSION_TOKEN_LEN];
        let now = Instant::now();
        let payload = (0..3_001).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let packets = packetize(&token, 1, false, &payload, 2, 1_200).unwrap();
        let mut reassembler = FrameReassembler::new(token, Duration::from_millis(50));

        // 三个数据包中的两个丢失，收到第二个校验包时立即恢复。
        assert_eq!(reassembler.push(now, &packets[3]).unwrap(), None);
        assert_eq!(reassembler.push(now, &packets[1]).unwrap(), None);
        assert_eq!(
            reassembler.push(now, &packets[4]).unwrap(),
            Some(VideoFrame { frame_id: 1, keyframe: false, payload }),
        );
        assert_eq!(
            reassembler.stats(),
            FecStats { fec_recovery_rate: 1.0, frames_completed: 1, frames_recovered: 1, frames_dropped: 0 },
        );
    }

    #[test]
    fn validates_wire_length_version_and_token() {
        let token = [9; SESSION_TOKEN_LEN];
        let mut packets = packetize(&token, 0x102, false, b"frame", 0, 1_200).unwrap();
        let packet = &mut packets[0];
        assert_eq!(&packet[..5], b"KFRF\x01");
        assert_eq!(&packet[21..35], &[0, 0, 0, 0, 0, 0, 1, 2, 0, 1, 0, 0, 9, 2]);
        let mut receiver = FrameReassembler::new(token, Duration::from_millis(50));
        let now = Instant::now();
        assert_eq!(
            receiver.push(now, &packet[..packet.len() - 1]),
            Err(DatagramError::InvalidDatagram)
        );
        packet[5] ^= 1;
        assert_eq!(receiver.push(now, packet), Err(DatagramError::WrongSession));
    }
}
