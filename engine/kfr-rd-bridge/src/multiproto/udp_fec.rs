use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};

use super::rs_fec::{FecError, MAX_DATA_SHARDS, RecoveryCounter, ReedSolomon};

pub use super::udp_channel::{MediaEndpoint, UdpMediaChannel};

pub const MAGIC: [u8; 4] = *b"KFRF";
pub const VERSION: u8 = 1;
pub const SESSION_TOKEN_LEN: usize = 16;
pub const HEADER_LEN: usize = 37;
pub const MAX_DATAGRAM_LEN: usize = 65_507;
pub type SessionToken = [u8; SESSION_TOKEN_LEN];
const KEYFRAME: u8 = 1;
const END_OF_GROUP: u8 = 2;
const FRAME_LEN_SIZE: usize = size_of::<u32>();
const FRAME_WINDOW: u64 = 16;
const MAX_FRAME_BYTES: usize = 4 * 1024 * 1024;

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
    group_index: usize,
    group_count: usize,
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
    if !(HEADER_LEN + FRAME_LEN_SIZE + 1..=MAX_DATAGRAM_LEN).contains(&datagram_len)
        || frame.is_empty()
    {
        return Err(DatagramError::InvalidDatagram);
    }
    let capacity = datagram_len - HEADER_LEN;
    let group_capacity = capacity * MAX_DATA_SHARDS - FRAME_LEN_SIZE;
    let group_count = frame.len().div_ceil(group_capacity);
    if frame.len() > MAX_FRAME_BYTES || group_count > u8::MAX as usize {
        return Err(DatagramError::FrameTooLarge);
    }
    let mut packets = Vec::new();
    for (group_index, group) in frame.chunks(group_capacity).enumerate() {
        let group_len = group.len() + FRAME_LEN_SIZE;
        let data_shards = group_len.div_ceil(capacity);
        let size = group_len.div_ceil(data_shards);
        let codec = ReedSolomon::new(data_shards, parity_shards)?;
        let mut bytes = Vec::with_capacity(data_shards * size);
        bytes.extend_from_slice(&(group.len() as u32).to_be_bytes());
        bytes.extend_from_slice(group);
        bytes.resize(data_shards * size, 0);
        let mut shards: Vec<_> = bytes.chunks_exact(size).map(<[u8]>::to_vec).collect();
        shards.extend(codec.encode(&shards)?);
        let count = shards.len();
        for (index, payload) in shards.into_iter().enumerate() {
            let mut packet = Vec::with_capacity(HEADER_LEN + size);
            packet.extend_from_slice(&MAGIC);
            packet.push(VERSION);
            packet.extend_from_slice(token);
            packet.extend_from_slice(&frame_id.to_be_bytes());
            packet.extend_from_slice(&[index as u8, data_shards as u8, parity_shards as u8]);
            packet.extend_from_slice(&(size as u16).to_be_bytes());
            packet
                .push(u8::from(keyframe) * KEYFRAME | u8::from(index + 1 == count) * END_OF_GROUP);
            packet.extend_from_slice(&[group_index as u8, group_count as u8]);
            packet.extend_from_slice(&payload);
            packets.push(packet);
        }
    }
    Ok(packets)
}

/// 重组前校验内层分片所属会话。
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
    first_acceptable_id: u64,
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
            first_acceptable_id: 0,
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

    pub(crate) fn next_expiry(&self) -> Option<Instant> {
        self.pending.values().map(|frame| frame.arrival + self.stale_after).min()
    }

    pub(crate) fn discard_before(&mut self, frame_id: u64) {
        self.first_acceptable_id = frame_id;
        self.pending.retain(|&id, pending| {
            if id >= frame_id {
                return true;
            }
            self.retired.insert(id);
            self.stats.frames_dropped += 1;
            self.recovery.record(pending.missing_data(), 0);
            false
        });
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
        if header.frame_id < self.first_acceptable_id
            || self.highest_id - header.frame_id >= FRAME_WINDOW
            || self.retired.contains(&header.frame_id)
        {
            return Ok(None);
        }
        let pending = self
            .pending
            .entry(header.frame_id)
            .or_insert_with(|| PendingFrame::new(now, &header));
        let progress = pending.push(&header, payload);
        if matches!(progress, Ok(None)) {
            return Ok(None);
        }
        let pending = self
            .pending
            .remove(&header.frame_id)
            .ok_or(DatagramError::InvalidDatagram)?;
        self.retired.insert(header.frame_id);
        match progress {
            Ok(Some(payload)) => {
                self.stats.frames_completed += 1;
                self.stats.frames_recovered += u64::from(pending.recovered != 0);
                self.recovery.record(pending.recovered, pending.recovered);
                Ok(Some(VideoFrame {
                    frame_id: header.frame_id,
                    keyframe: pending.keyframe,
                    payload,
                }))
            }
            Ok(None) => Ok(None),
            Err(error) => {
                self.stats.frames_dropped += 1;
                self.recovery.record(pending.missing_data(), 0);
                Err(error)
            }
        }
    }
}

struct PendingFrame {
    arrival: Instant,
    groups: Vec<Group>,
    completed: usize,
    recovered: usize,
    bytes: usize,
    keyframe: bool,
}

#[derive(Default)]
enum Group {
    #[default]
    Missing,
    Partial(PendingGroup),
    Complete(Vec<u8>),
}

impl PendingFrame {
    fn new(arrival: Instant, header: &Header) -> Self {
        let mut groups = Vec::new();
        groups.resize_with(header.group_count, Group::default);
        Self {
            arrival,
            groups,
            completed: 0,
            recovered: 0,
            bytes: 0,
            keyframe: header.flags & KEYFRAME != 0,
        }
    }

    fn missing_data(&self) -> usize {
        self.groups
            .iter()
            .filter_map(|group| match group {
                Group::Partial(group) => Some(group.missing_data()),
                _ => None,
            })
            .sum()
    }

    fn push(&mut self, header: &Header, payload: &[u8]) -> Result<Option<Vec<u8>>, DatagramError> {
        if self.keyframe != (header.flags & KEYFRAME != 0)
            || self.groups.len() != header.group_count
        {
            return Err(DatagramError::InvalidDatagram);
        }
        let slot = &mut self.groups[header.group_index];
        if matches!(slot, Group::Missing) {
            *slot = Group::Partial(PendingGroup::new(header, payload.len()));
        }
        let Group::Partial(group) = slot else {
            return Ok(None);
        };
        if group.size != payload.len()
            || group.data != header.data_shards
            || group.shards.len() != header.data_shards + header.parity_shards
        {
            return Err(DatagramError::InvalidDatagram);
        }
        if group.shards[header.shard_idx].is_some() {
            return Ok(None);
        }
        self.bytes += payload.len();
        if self.bytes > MAX_FRAME_BYTES + u8::MAX as usize * (FRAME_LEN_SIZE + MAX_DATA_SHARDS) {
            return Err(DatagramError::FrameTooLarge);
        }
        group.shards[header.shard_idx] = Some(payload.to_vec());
        group.received += 1;
        if group.received < group.data {
            return Ok(None);
        }
        let Group::Partial(group) = std::mem::take(slot) else {
            return Err(DatagramError::InvalidDatagram);
        };
        self.recovered += group.missing_data();
        *slot = Group::Complete(group.finish()?);
        self.completed += 1;
        if self.completed < self.groups.len() {
            return Ok(None);
        }
        let mut bytes = Vec::with_capacity(self.bytes);
        for group in &mut self.groups {
            if let Group::Complete(payload) = std::mem::take(group) {
                bytes.extend(payload);
            }
        }
        if bytes.len() > MAX_FRAME_BYTES {
            return Err(DatagramError::FrameTooLarge);
        }
        Ok(Some(bytes))
    }
}

struct PendingGroup {
    shards: Vec<Option<Vec<u8>>>,
    data: usize,
    size: usize,
    received: usize,
}

impl PendingGroup {
    fn new(header: &Header, size: usize) -> Self {
        Self {
            shards: vec![None; header.data_shards + header.parity_shards],
            data: header.data_shards,
            size,
            received: 0,
        }
    }

    fn missing_data(&self) -> usize {
        self.shards[..self.data]
            .iter()
            .filter(|shard| shard.is_none())
            .count()
    }

    fn finish(mut self) -> Result<Vec<u8>, DatagramError> {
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
        Ok(bytes)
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
        group_index: packet[35].into(),
        group_count: packet[36].into(),
        shard_idx: packet[29].into(),
        data_shards: packet[30].into(),
        parity_shards: packet[31].into(),
        flags: packet[34],
    };
    let size = usize::from(u16::from_be_bytes([packet[32], packet[33]]));
    let count = header.data_shards + header.parity_shards;
    ReedSolomon::new(header.data_shards, header.parity_shards)?;
    if header.shard_idx >= count
        || header.group_index >= header.group_count
        || size == 0
        || packet.len() != HEADER_LEN + size
        || header.flags & !(KEYFRAME | END_OF_GROUP) != 0
        || (header.flags & END_OF_GROUP != 0) != (header.shard_idx + 1 == count)
    {
        return Err(DatagramError::InvalidDatagram);
    }
    Ok((header, &packet[HEADER_LEN..]))
}

#[cfg(test)]
mod tests {
    use super::*;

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
            Some(VideoFrame {
                frame_id: 1,
                keyframe: false,
                payload
            }),
        );
        assert_eq!(
            reassembler.stats(),
            FecStats {
                fec_recovery_rate: 1.0,
                frames_completed: 1,
                frames_recovered: 1,
                frames_dropped: 0
            },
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
