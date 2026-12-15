use crate::cheat::CheatEntry;
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const PROTOCOL_VERSION: u16 = 4;
pub const DISCOVERY_MAGIC: &[u8; 8] = b"LRETRO01";
pub const DISCOVERY_QUERY_MAGIC: &[u8; 8] = b"LRETROQ1";
pub const DISCOVERY_MULTICAST_V4: [u8; 4] = [239, 255, 45, 68];
pub const MAX_TCP_FRAME_BYTES: usize = 64 * 1024 * 1024; // 64MB cap (for large savestates/chunks)
/// MTU-safe UDP payload chunk size for H.264 NAL units and audio packets
pub const H264_UDP_CHUNK_BYTES: usize = 1200;

/// Video transport codec negotiated during Stream-mode handshake:
/// - `H264`: Hardware MediaCodec H.264 CBR over UDP chunks (zero HOL blocking, 4-8 Mbps steady)
/// - `Rgb565Lz4`: Pure-Rust lossless RGB565 + motion-compensated XOR + LZ4 over TCP (universal fallback)
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum StreamCodec {
    #[default]
    Rgb565Lz4,
    H264,
}

impl StreamCodec {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rgb565Lz4 => "rgb565_lz4",
            Self::H264 => "h264_udp",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Rgb565Lz4 => "无损像素流",
            Self::H264 => "H.264硬解UDP",
        }
    }
}

/// LAN Netplay transport architecture:
/// - `Stream` (default): Host-only emulation + real-time RGB565/XOR-Delta/LZ4 video + PCM audio stream
///   (RustDesk / Parsec style: 0 desync, 0 rollback, 0 ROM sync, works on any 60Hz/120Hz phone/PC).
/// - `Rollback`: Dual-side deterministic Libretro emulation with state snapshots (legacy / low-bandwidth).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub enum NetplayMode {
    #[default]
    Stream,
    Rollback,
}

impl NetplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Rollback => "rollback",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stream => "极速串流",
            Self::Rollback => "回滚同步",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomBeacon {
    pub protocol_version: u16,
    pub room_id: u64,
    pub room_name: String,
    pub host_name: String,
    pub control_port: u16,
    pub udp_port: u16,
    pub core_id: String,
    pub game_title: String,
    pub game_rel_path: String,
    pub player_count: u8,
    pub max_players: u8,
    pub current_frame: u64,
    #[serde(default)]
    pub netplay_mode: NetplayMode,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum FileTargetDir {
    Roms,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RequiredFileSpec {
    pub file_id: String,
    pub target_dir: FileTargetDir,
    pub rel_path: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub is_primary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlayerInfo {
    pub client_id: u32, // 0 = host
    pub nickname: String,
    pub seat: Option<u8>, // Some(0..4) = 1P..4P, None = spectator
    pub ping_ms: u32,
    pub is_host: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientToHost {
    Hello {
        protocol_version: u16,
        nickname: String,
        installed_cores: Vec<String>,
        udp_port: u16,
        #[serde(default)]
        supports_h264: bool,
    },
    RequestFile {
        file_id: String,
        offset: u64,
    },
    ReadyToJoin {
        desired_seat: Option<u8>,
    },
    RequestSeatChange {
        seat: Option<u8>,
    },
    RequestResync {
        frame: u64,
    },
    /// Low-latency TCP_NODELAY input path (guarantees controls work even if UDP 45680 is firewalled)
    InputFrame {
        seat: u8,
        latest_frame: u64,
        inputs: Vec<(u64, u16)>,
    },
    /// Stream-mode instant raw controller state over TCP_NODELAY
    StreamInput {
        seat: u8,
        mask: u16,
    },
    Ping {
        seq: u32,
        client_time_ms: u64,
    },
    Leave {
        reason: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HostToClient {
    Welcome {
        client_id: u32,
        room_name: String,
        host_name: String,
        core_id: String,
        game_title: String,
        primary_rom_rel_path: String,
        max_players: u8,
        input_delay: u8,
        max_rollback: u8,
        udp_port: u16,
        netplay_mode: NetplayMode,
        #[serde(default)]
        stream_codec: StreamCodec,
        files: Vec<RequiredFileSpec>,
        players: Vec<PlayerInfo>,
    },
    Reject {
        reason: String,
    },
    FileChunk {
        file_id: String,
        offset: u64,
        data: Vec<u8>,
        eof: bool,
    },
    JoinSnapshot {
        assigned_seat: Option<u8>,
        frame: u64,
        compressed_state: Vec<u8>,
        state_crc32: u32,
        cheats: Vec<CheatEntry>,
        players: Vec<PlayerInfo>,
    },
    ResyncSnapshot {
        frame: u64,
        compressed_state: Vec<u8>,
        state_crc32: u32,
    },
    /// Authoritative frame inputs delivered over TCP_NODELAY when UDP hasn't been confirmed yet
    FrameBundle {
        latest_frame: u64,
        frames: Vec<(u64, [u16; 4])>,
        state_check: Option<(u64, u32)>,
    },
    PlayersUpdated {
        players: Vec<PlayerInfo>,
    },
    CheatsUpdated {
        apply_at_frame: u64,
        cheats: Vec<CheatEntry>,
    },
    /// Stream-mode live video + audio packet from Host to Clients (RGB565+LZ4 path)
    StreamMedia {
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        video_lz4: Vec<u8>,
        audio_sample_rate: u32,
        audio_pcm: Vec<i16>,
    },
    /// Stream-mode H.264 NAL unit delivered over TCP (fallback before UDP is confirmed or if UDP blocked)
    StreamH264 {
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        nal_bytes: Vec<u8>,
    },
    /// Stream-mode audio packet delivered over TCP (fallback before UDP is confirmed)
    StreamAudio {
        sample_rate: u32,
        pcm: Vec<i16>,
    },
    GameChanged {
        core_id: String,
        game_title: String,
        primary_rom_rel_path: String,
        netplay_mode: NetplayMode,
        files: Vec<RequiredFileSpec>,
    },
    HostClosing {
        reason: String,
    },
    Pong {
        seq: u32,
        client_time_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum UdpNetplayPacket {
    ClientInput {
        client_id: u32,
        seat: u8,
        latest_frame: u64,
        /// Redundant sliding window of recent (frame, bitmask) pairs
        inputs: Vec<(u64, u16)>,
    },
    HostFrameBundle {
        latest_frame: u64,
        /// Recent frames of authoritative 4-player inputs
        frames: Vec<(u64, [u16; 4])>,
        /// Periodic (frame, crc32) for desync detection
        state_check: Option<(u64, u32)>,
    },
    /// Stream-mode ultra-low-latency raw controller bitmask over UDP
    StreamInput {
        client_id: u32,
        seat: u8,
        mask: u16,
    },
    /// Stream-mode MTU-fragmented hardware H.264 NAL chunk over UDP (zero TCP HOL blocking)
    StreamH264Chunk {
        frame: u64,
        width: u16,
        height: u16,
        aspect_ratio: f32,
        is_keyframe: bool,
        chunk_idx: u16,
        chunk_count: u16,
        data: Vec<u8>,
    },
    /// Stream-mode MTU-safe PCM stereo audio chunk over UDP
    StreamAudio {
        frame: u64,
        sample_rate: u32,
        pcm: Vec<i16>,
    },
}

pub async fn write_framed<W, T>(writer: &mut W, msg: &T) -> Result<()>
where
    W: AsyncWriteExt + Unpin,
    T: Serialize,
{
    let payload_len = bincode::serialized_size(msg)? as usize;
    if payload_len > MAX_TCP_FRAME_BYTES {
        return Err(anyhow!("消息超过最大长度限制: {} bytes", payload_len));
    }
    let mut framed = Vec::with_capacity(4 + payload_len);
    framed.extend_from_slice(&(payload_len as u32).to_be_bytes());
    bincode::serialize_into(&mut framed, msg)?;
    writer.write_all(&framed).await?;
    Ok(())
}

pub async fn read_framed<R, T>(reader: &mut R) -> Result<T>
where
    R: AsyncReadExt + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_TCP_FRAME_BYTES {
        return Err(anyhow!("收到非法超长帧: {} bytes", len));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    let msg = bincode::deserialize(&buf)?;
    Ok(msg)
}

pub fn compress_state(raw: &[u8]) -> Result<Vec<u8>> {
    use flate2::Compression;
    use flate2::write::ZlibEncoder;
    use std::io::Write;
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
    enc.write_all(raw)?;
    Ok(enc.finish()?)
}

pub fn decompress_state(compressed: &[u8]) -> Result<Vec<u8>> {
    use flate2::read::ZlibDecoder;
    use std::io::Read;
    let mut dec = ZlibDecoder::new(compressed);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)?;
    Ok(out)
}
