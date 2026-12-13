//! The `qemu.gpu-buffers` extension, version 1: GPU buffers as one optional
//! capability whose kinds the viewer lists and the producer answers, `PATH`
//! announcing the choice, and the reason codes shared by both sides.

use super::wire::{ext_type, Out, Rd, WireError, F_HANDLE, F_MUST};

pub const NAME: &str = "qemu.gpu-buffers";
pub const VERSION: u16 = 1;

/// Extension message numbers.
pub const SIDE_SOCKET: u8 = 1;
pub const PATH: u8 = 2;
pub const IMPORT_FAILED: u8 = 3;
pub const PATH_AVAILABLE: u8 = 4;

/// Kind numbers are the storage class numbers.
pub const KIND_SHM: u32 = 1;
pub const KIND_DMABUF: u32 = 2;
pub const KIND_D3D12: u32 = 4;
pub const KIND_IOSURFACE: u32 = 5;
pub const KIND_AHB: u32 = 6;

/// `PATH.flags`: the producer sends `PATH_AVAILABLE` when the cause clears.
pub const FLAG_TEMPORARY: u32 = 1;

/// Why a head is where it is. A viewer's `withheld` field carries one too.
pub mod reason {
    pub const NONE: u32 = 0;
    pub const NOT_OFFERED: u32 = 1;
    pub const CPU_HEAD: u32 = 2;
    pub const MISMATCH: u32 = 3;
    pub const ALLOCATE: u32 = 4;
    pub const FILL: u32 = 5;
    pub const VIEWER_IMPORT: u32 = 6;
    pub const CARRIAGE: u32 = 7;
    pub const GPU_STARTING: u32 = 8;
    pub const GPU_NOT_USABLE: u32 = 9;
    pub const SHARED: u32 = 10;
    pub const SET_LIMIT: u32 = 11;
    pub const WITHHELD: u32 = 12;

    /// The failures a viewer withholds a kind for: 3 to 7.
    pub fn is_failure(code: u32) -> bool {
        matches!(code, MISMATCH..=VIEWER_IMPORT | CARRIAGE | WITHHELD)
    }

    /// Causes that clear by themselves: 8 to 11.
    pub fn is_temporary(code: u32) -> bool {
        matches!(code, GPU_STARTING..=SET_LIMIT)
    }
}

pub fn reason_name(code: u32) -> &'static str {
    match code {
        reason::NONE => "none",
        reason::NOT_OFFERED => "not offered",
        reason::CPU_HEAD => "CPU head",
        reason::MISMATCH => "mismatch",
        reason::ALLOCATE => "allocate",
        reason::FILL => "fill",
        reason::VIEWER_IMPORT => "viewer import",
        reason::CARRIAGE => "carriage",
        reason::GPU_STARTING => "GPU starting",
        reason::GPU_NOT_USABLE => "GPU not usable",
        reason::SHARED => "shared",
        reason::SET_LIMIT => "set limit",
        reason::WITHHELD => "withheld",
        _ => "unknown",
    }
}

pub fn kind_name(kind: u32) -> &'static str {
    match kind {
        KIND_SHM => "shared memory",
        KIND_DMABUF => "dma-buf",
        KIND_D3D12 => "D3D12",
        KIND_IOSURFACE => "IOSurface",
        KIND_AHB => "hardware buffer",
        _ => "unknown kind",
    }
}

/// The longest `PATH` text and the longest viewer text a producer keeps.
pub const TEXT_MAX: usize = 400;

/// One kind a viewer can import, as measured on its own GPU device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindOffer {
    pub kind: u32,
    /// Zero, or the reason code that made the viewer withhold the kind.
    pub withheld: u32,
    pub fourcc: Vec<u32>,
    /// dma-buf only.
    pub modifier: Vec<u64>,
    /// dma-buf: Vulkan device and driver UUID; D3D12: the LUID in the first
    /// eight bytes; IOSurface and hardware buffers: zero.
    pub adapter: [u8; 32],
    /// Hardware buffers: the usage bits the viewer needs to sample.
    pub usage: u64,
}

impl KindOffer {
    pub fn new(kind: u32, fourcc: &[u32]) -> KindOffer {
        KindOffer {
            kind,
            withheld: 0,
            fourcc: fourcc.to_vec(),
            modifier: vec![],
            adapter: [0; 32],
            usage: 0,
        }
    }
}

fn valid_kind(kind: u32) -> bool {
    matches!(kind, KIND_DMABUF | KIND_D3D12 | KIND_IOSURFACE | KIND_AHB)
}

/// The viewer's offer payload: the kinds it can import now, at most four.
pub fn encode_offer(kinds: &[KindOffer]) -> Vec<u8> {
    let mut o = Out::new(0, 0);
    o.u32(kinds.len() as u32).u32(0);
    for k in kinds {
        o.u32(k.kind)
            .u32(k.withheld)
            .u32(k.fourcc.len() as u32)
            .u32(k.modifier.len() as u32);
        o.bytes(&k.adapter).u64(k.usage);
        for f in &k.fourcc {
            o.u32(*f);
        }
        o.pad();
        for m in &k.modifier {
            o.u64(*m);
        }
    }
    o.0[8..].to_vec()
}

pub fn decode_offer(payload: &[u8]) -> Result<Vec<KindOffer>, WireError> {
    let mut framed = vec![0; 8];
    framed.extend_from_slice(payload);
    let mut r = Rd::new(&framed);
    let n = r.u32()?;
    r.skip(4)?;
    if n > 4 {
        return Err(WireError("more than four GPU kinds offered"));
    }
    let mut out: Vec<KindOffer> = Vec::new();
    for _ in 0..n {
        let kind = r.u32()?;
        let withheld = r.u32()?;
        let (nf, nm) = (r.u32()? as usize, r.u32()? as usize);
        if !valid_kind(kind) || out.iter().any(|k| k.kind == kind) {
            return Err(WireError("bad or repeated GPU kind"));
        }
        if !(1..=8).contains(&nf) || nm > 16 {
            return Err(WireError("GPU kind format or modifier count out of range"));
        }
        let mut adapter = [0u8; 32];
        adapter.copy_from_slice(r.take(32)?);
        let usage = r.u64()?;
        let mut fourcc = Vec::with_capacity(nf);
        for _ in 0..nf {
            fourcc.push(r.u32()?);
        }
        r.skip((8 - nf * 4 % 8) % 8)?;
        let mut modifier = Vec::with_capacity(nm);
        for _ in 0..nm {
            modifier.push(r.u64()?);
        }
        out.push(KindOffer {
            kind,
            withheld,
            fourcc,
            modifier,
            adapter,
            usage,
        });
    }
    Ok(out)
}

/// What the producer says about one offered kind on this host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindAnswer {
    pub kind: u32,
    /// Zero: can lend. Otherwise the reason code.
    pub status: u32,
    /// What the kind needs to travel: an adapter id, or IOSurface's token and
    /// Mach service. Empty for hardware buffers.
    pub carriage: Vec<u8>,
}

pub fn encode_accept(kinds: &[KindAnswer]) -> Vec<u8> {
    let mut o = Out::new(0, 0);
    o.u32(kinds.len() as u32).u32(0);
    for k in kinds {
        o.u32(k.kind)
            .u32(k.status)
            .u32(k.carriage.len() as u32)
            .u32(0);
        o.bytes(&k.carriage).pad();
    }
    o.0[8..].to_vec()
}

pub fn decode_accept(payload: &[u8]) -> Result<Vec<KindAnswer>, WireError> {
    let mut framed = vec![0; 8];
    framed.extend_from_slice(payload);
    let mut r = Rd::new(&framed);
    let n = r.u32()?;
    r.skip(4)?;
    if n > 4 {
        return Err(WireError("more than four GPU kinds answered"));
    }
    let mut out = Vec::new();
    for _ in 0..n {
        let kind = r.u32()?;
        let status = r.u32()?;
        let len = r.u32()? as usize;
        r.skip(4)?;
        let carriage = r.take(len)?.to_vec();
        r.skip((8 - len % 8) % 8)?;
        out.push(KindAnswer {
            kind,
            status,
            carriage,
        });
    }
    Ok(out)
}

/// The side socket of hardware buffers, the first message of the extension.
pub fn side_socket(index: u8) -> Vec<u8> {
    let mut o = Out::new(ext_type(index, SIDE_SOCKET), F_MUST | F_HANDLE);
    o.u64(0);
    o.finish()
}

/// `PATH`: where a head is and why. Sent only at start points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub head: u32,
    /// `KIND_SHM`, or a GPU kind.
    pub kind: u32,
    pub reason: u32,
    pub flags: u32,
    pub path_seq: u64,
    pub text: String,
}

impl Path {
    pub fn encode(&self, index: u8) -> Vec<u8> {
        let text = clip(&self.text);
        let mut o = Out::new(ext_type(index, PATH), F_MUST);
        o.u32(self.head)
            .u32(self.kind)
            .u32(self.reason)
            .u32(self.flags);
        o.u64(self.path_seq).u32(text.len() as u32).u32(0);
        o.bytes(text.as_bytes());
        o.finish()
    }

    pub fn decode(m: &[u8]) -> Result<Path, WireError> {
        let mut r = Rd::new(m);
        let (head, kind, reason, flags) = (r.u32()?, r.u32()?, r.u32()?, r.u32()?);
        let path_seq = r.u64()?;
        let n = r.u32()? as usize;
        r.skip(4)?;
        if n > TEXT_MAX {
            return Err(WireError("PATH text too long"));
        }
        Ok(Path {
            head,
            kind,
            reason,
            flags,
            path_seq,
            text: String::from_utf8_lossy(r.take(n)?).into_owned(),
        })
    }

    pub fn temporary(&self) -> bool {
        self.flags & FLAG_TEMPORARY != 0
    }
}

/// `PATH_AVAILABLE`: the cause of a temporary fallback has cleared.
pub fn path_available(index: u8, head: u32, kind: u32) -> Vec<u8> {
    let mut o = Out::new(ext_type(index, PATH_AVAILABLE), 0);
    o.u32(head).u32(kind);
    o.finish()
}

pub fn decode_path_available(m: &[u8]) -> Result<(u32, u32), WireError> {
    let mut r = Rd::new(m);
    Ok((r.u32()?, r.u32()?))
}

/// `IMPORT_FAILED` with text, viewer to producer.
pub fn import_failed(index: u8, region: u32, reason: u32, text: &str) -> Vec<u8> {
    let text = clip(text);
    let mut o = Out::new(ext_type(index, IMPORT_FAILED), F_MUST);
    o.u32(region).u32(reason).u32(text.len() as u32).u32(0);
    o.bytes(text.as_bytes());
    o.finish()
}

pub fn decode_import_failed(m: &[u8]) -> Result<(u32, u32, String), WireError> {
    let mut r = Rd::new(m);
    let (region, why, n) = (r.u32()?, r.u32()?, r.u32()? as usize);
    r.skip(4)?;
    if n > TEXT_MAX {
        return Err(WireError("IMPORT_FAILED text too long"));
    }
    Ok((
        region,
        why,
        String::from_utf8_lossy(r.take(n)?).into_owned(),
    ))
}

/// `text` cut to [`TEXT_MAX`] bytes at a character boundary.
pub fn clip(text: &str) -> &str {
    if text.len() <= TEXT_MAX {
        return text;
    }
    let mut end = TEXT_MAX;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Header, FOURCC_AB24, FOURCC_XR24};

    #[test]
    fn an_offer_round_trips_with_odd_format_counts_and_modifiers() {
        let mut dma = KindOffer::new(KIND_DMABUF, &[FOURCC_XR24, FOURCC_AB24, 7]);
        dma.modifier = vec![0, 0x0100_0000_0000_0001];
        dma.adapter = [9; 32];
        let mut ahb = KindOffer::new(KIND_AHB, &[FOURCC_AB24]);
        ahb.withheld = reason::FILL;
        ahb.usage = 1 << 8;
        let p = encode_offer(&[dma.clone(), ahb.clone()]);
        assert_eq!(p.len() % 8, 0);
        assert_eq!(decode_offer(&p).unwrap(), vec![dma, ahb]);
    }

    #[test]
    fn an_offer_naming_a_repeated_or_unknown_kind_or_too_many_is_refused() {
        let k = KindOffer::new(KIND_AHB, &[FOURCC_AB24]);
        assert!(decode_offer(&encode_offer(&[k.clone(), k.clone()])).is_err());
        assert!(decode_offer(&encode_offer(&[KindOffer::new(3, &[1])])).is_err());
        assert!(decode_offer(&encode_offer(&[KindOffer::new(KIND_AHB, &[])])).is_err());
        let five: Vec<_> = [2, 4, 5, 6, 2]
            .iter()
            .map(|&k| KindOffer::new(k, &[1]))
            .collect();
        assert!(decode_offer(&encode_offer(&five)).is_err());
        assert!(decode_offer(&[1, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert_eq!(decode_offer(&encode_offer(&[])).unwrap(), vec![]);
    }

    #[test]
    fn an_accept_round_trips_with_a_carriage_of_any_length() {
        let a = [
            KindAnswer {
                kind: KIND_DMABUF,
                status: 0,
                carriage: vec![5; 32],
            },
            KindAnswer {
                kind: KIND_AHB,
                status: reason::MISMATCH,
                carriage: vec![],
            },
            KindAnswer {
                kind: KIND_IOSURFACE,
                status: 0,
                carriage: vec![1; 3],
            },
        ];
        let p = encode_accept(&a);
        assert_eq!(p.len() % 8, 0);
        assert_eq!(decode_accept(&p).unwrap(), a);
    }

    #[test]
    fn path_and_the_other_messages_round_trip_with_their_flags() {
        let path = Path {
            head: 2,
            kind: KIND_SHM,
            reason: reason::GPU_STARTING,
            flags: FLAG_TEMPORARY,
            path_seq: 7,
            text: "the board's GPU is still opening".into(),
        };
        let m = path.encode(3);
        let h = Header::parse(&m).unwrap();
        assert_eq!((h.ty, h.flags), (ext_type(3, PATH), F_MUST));
        assert_eq!(Path::decode(&m).unwrap(), path);
        assert!(path.temporary());
        let m = path_available(3, 2, KIND_AHB);
        assert_eq!(Header::parse(&m).unwrap().ty, ext_type(3, PATH_AVAILABLE));
        assert_eq!(decode_path_available(&m).unwrap(), (2, KIND_AHB));
        let m = import_failed(3, 11, 4, "out of memory");
        assert_eq!(
            decode_import_failed(&m).unwrap(),
            (11, 4, "out of memory".into())
        );
    }

    #[test]
    fn text_is_cut_at_400_bytes_on_a_character_boundary() {
        let long = "é".repeat(300);
        let m = Path {
            head: 0,
            kind: 1,
            reason: 0,
            flags: 0,
            path_seq: 1,
            text: long,
        }
        .encode(1);
        let back = Path::decode(&m).unwrap();
        assert_eq!(back.text.len(), 400);
        assert!(back.text.chars().all(|c| c == 'é'));
    }

    #[test]
    fn the_side_socket_message_is_the_one_the_viewer_expects() {
        let m = side_socket(2);
        let h = Header::parse(&m).unwrap();
        assert_eq!(h.ty, ext_type(2, SIDE_SOCKET));
        assert_eq!(h.flags, F_MUST | F_HANDLE);
        assert_eq!((m.len(), &m[8..]), (16, &[0u8; 8][..]));
    }
}
