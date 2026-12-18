//! A2 qualification: the page decoder never panics, never accepts a damaged or foreign page,
//! and round-trips every valid page exactly.
use nexus_storage::{decode, encode, PageId, MAX_PAYLOAD, PAGE_SIZE};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// Independent CRC-32 (IEEE, reflected) so the test does not trust the code under test.
fn crc32(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for &x in b {
        c ^= x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xedb8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn reseal(p: &mut [u8]) {
    let c = crc32(&p[..PAGE_SIZE - 4]);
    p[PAGE_SIZE - 4..].copy_from_slice(&c.to_le_bytes());
}

#[test]
fn round_trip_every_payload_length() {
    let mut r = Rng(0x1234_5678_9abc_def1);
    for len in 0..=MAX_PAYLOAD {
        let id = PageId {
            slot: r.next(),
            generation: (r.next() as u32).max(1),
        };
        let payload = r.bytes(len);
        let page = encode(id, &payload).unwrap();
        assert_eq!(
            crc32(&page[..PAGE_SIZE - 4]).to_le_bytes(),
            page[PAGE_SIZE - 4..],
            "checksum is CRC-32"
        );
        let (got_id, got) = decode(&page).unwrap();
        assert_eq!((got_id, got), (id, payload.as_slice()));
    }
    assert!(encode(
        PageId {
            slot: 0,
            generation: 1
        },
        &vec![0; MAX_PAYLOAD + 1]
    )
    .is_err());
    assert!(encode(
        PageId {
            slot: 0,
            generation: 0
        },
        b"x"
    )
    .is_err());
}

#[test]
fn every_single_bit_flip_is_rejected() {
    let mut r = Rng(7);
    let page = encode(
        PageId {
            slot: 3,
            generation: 9,
        },
        &r.bytes(1000),
    )
    .unwrap();
    for bit in 0..PAGE_SIZE * 8 {
        let mut p = page;
        p[bit / 8] ^= 1 << (bit % 8);
        assert!(decode(&p).is_err(), "flip of bit {bit} accepted");
    }
}

#[test]
fn every_truncation_and_extension_is_rejected() {
    let page = encode(
        PageId {
            slot: 1,
            generation: 1,
        },
        b"payload",
    )
    .unwrap();
    for n in 0..PAGE_SIZE {
        assert!(decode(&page[..n]).is_err(), "truncation to {n} accepted");
    }
    let mut longer = page.to_vec();
    longer.push(0);
    assert!(decode(&longer).is_err());
}

#[test]
fn random_and_resealed_garbage_never_panics_or_lies() {
    let mut r = Rng(0xdead_beef);
    let mut accepted = 0;
    for i in 0..20_000 {
        let mut p = r.bytes(PAGE_SIZE);
        if i % 2 == 0 {
            // Valid magic and checksum over arbitrary header and body: exercises field checks.
            p[..4].copy_from_slice(b"NX01");
            let n = (r.next() % (MAX_PAYLOAD as u64 + 64)) as u32;
            p[16..20].copy_from_slice(&n.to_le_bytes());
            if i % 4 == 0 && (n as usize) <= MAX_PAYLOAD {
                for b in &mut p[20 + n as usize..PAGE_SIZE - 4] {
                    *b = 0;
                }
            }
            reseal(&mut p);
        }
        if let Ok((id, payload)) = decode(&p) {
            // Anything accepted must be exactly what encode would have produced.
            assert_eq!(encode(id, payload).unwrap().as_slice(), p.as_slice());
            accepted += 1;
        }
    }
    assert!(accepted > 0, "resealed well-formed pages must be accepted");
}

/// ADR 0002: the magic is the format version; any other version is rejected even with a
/// valid checksum.
#[test]
fn unknown_format_versions_are_rejected() {
    let page = encode(
        PageId {
            slot: 1,
            generation: 1,
        },
        b"v",
    )
    .unwrap();
    for magic in [b"NX02", b"NX00", b"nx01", b"\0\0\0\0"] {
        let mut p = page;
        p[..4].copy_from_slice(magic);
        reseal(&mut p);
        assert!(decode(&p).is_err(), "{magic:?} accepted");
    }
}
