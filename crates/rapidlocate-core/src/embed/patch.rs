//! Changes to a file as a short list of byte operations, applied while the file is copied.
//!
//! Applying a list also gives the list that takes it back, so undo restores the file byte for
//! byte. `Replace` checks the bytes it replaces: a file changed since it was read is not
//! patched.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::source::MAX_READ;

/// Undo removes what was appended: at most a structure and its box header.
const MAX_REMOVE: usize = 2 * MAX_READ;
/// Maximum number of byte operations in a single patch (protects against crafted journals).
const MAX_OPS: usize = 4096;
/// Reusable streaming copy buffer size.
const COPY_BUF_SIZE: usize = 256 * 1024;

/// One change, at an offset of the file it applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Op {
    /// The bytes `old` at `at` become `new`, of the same length.
    Replace {
        at: u64,
        #[serde(with = "hex_bytes")]
        old: Vec<u8>,
        #[serde(with = "hex_bytes")]
        new: Vec<u8>,
    },
    /// `bytes` go in before the byte at `at`; at the length of the file, they are appended.
    Insert {
        at: u64,
        #[serde(with = "hex_bytes")]
        bytes: Vec<u8>,
    },
    /// The `len` bytes at `at` go.
    Remove { at: u64, len: u64 },
}

impl Op {
    pub(super) fn at(&self) -> u64 {
        match self {
            Op::Replace { at, .. } | Op::Insert { at, .. } | Op::Remove { at, .. } => *at,
        }
    }

    /// How many bytes of the input the operation takes.
    fn consumed(&self) -> u64 {
        match self {
            Op::Replace { old, .. } => old.len() as u64,
            Op::Insert { .. } => 0,
            Op::Remove { len, .. } => *len,
        }
    }

    /// How many bytes longer (or shorter) the output gets, or `None` on overflow.
    pub(super) fn growth(&self) -> Option<i64> {
        match self {
            Op::Replace { .. } => Some(0),
            Op::Insert { bytes, .. } => i64::try_from(bytes.len()).ok(),
            Op::Remove { len, .. } => i64::try_from(*len).ok().and_then(i64::checked_neg),
        }
    }

    /// The same operation `by` bytes further into a file.
    pub(super) fn shifted(self, by: u64) -> Option<Op> {
        Some(match self {
            Op::Replace { at, old, new } => Op::Replace {
                at: at.checked_add(by)?,
                old,
                new,
            },
            Op::Insert { at, bytes } => Op::Insert {
                at: at.checked_add(by)?,
                bytes,
            },
            Op::Remove { at, len } => Op::Remove {
                at: at.checked_add(by)?,
                len,
            },
        })
    }
}

/// Why a list could not be applied.
#[derive(Debug)]
pub(super) enum PatchError {
    /// The input is not what the list was made for: changed since, or shorter or longer.
    Changed,
    /// The list itself is wrong (overlapping, out of order, or over limits); a bug or tampered
    /// journal, not a bad photo.
    Invalid,
    Io(io::Error),
}

impl From<io::Error> for PatchError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::UnexpectedEof => PatchError::Changed,
            _ => PatchError::Io(e),
        }
    }
}

/// What applying a list did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Applied {
    pub before_sha256: String,
    pub after_sha256: String,
    /// The list that turns the output back into the input (empty when called via
    /// [`apply_without_undo`]).
    pub undo: Vec<Op>,
}

/// Checks that `ops` are within limits, in order, do not overlap and stay within `len` bytes.
pub(super) fn check(ops: &[Op], len: u64) -> Result<(), PatchError> {
    if ops.len() > MAX_OPS {
        return Err(PatchError::Invalid);
    }
    let mut end = 0u64; // first input byte not yet taken
    let mut last_insert: Option<u64> = None;
    for op in ops {
        let at = op.at();
        if at < end || (last_insert == Some(at) && matches!(op, Op::Insert { .. })) {
            return Err(PatchError::Invalid);
        }
        match op {
            Op::Replace { old, new, .. } => {
                if old.len() != new.len() || old.len() > MAX_REMOVE {
                    return Err(PatchError::Invalid);
                }
            }
            Op::Insert { bytes, .. } => {
                if bytes.len() > MAX_REMOVE {
                    return Err(PatchError::Invalid);
                }
            }
            Op::Remove { len: rem, .. } => {
                if *rem > MAX_REMOVE as u64 {
                    return Err(PatchError::Invalid);
                }
            }
        }
        end = at.checked_add(op.consumed()).ok_or(PatchError::Invalid)?;
        if end > len {
            return Err(PatchError::Invalid);
        }
        last_insert = matches!(op, Op::Insert { .. }).then_some(at);
    }
    Ok(())
}

/// Copies `input` (of `len` bytes) to `output`, applying `ops` on the way and recording the
/// inverse `undo` list.
pub(super) fn apply<R: Read, W: Write>(
    input: R,
    len: u64,
    ops: &[Op],
    output: W,
) -> Result<Applied, PatchError> {
    apply_inner(input, len, ops, output, true)
}

/// Copies `input` (of `len` bytes) to `output`, applying `ops` without recording an inverse
/// list (used for undo, so removed regions are streamed instead of buffered in RAM).
pub(super) fn apply_without_undo<R: Read, W: Write>(
    input: R,
    len: u64,
    ops: &[Op],
    output: W,
) -> Result<Applied, PatchError> {
    apply_inner(input, len, ops, output, false)
}

fn apply_inner<R: Read, W: Write>(
    mut input: R,
    len: u64,
    ops: &[Op],
    mut output: W,
    record_undo: bool,
) -> Result<Applied, PatchError> {
    check(ops, len)?;
    let mut hashes = (Sha256::new(), Sha256::new());
    let mut buf = vec![0u8; COPY_BUF_SIZE];
    let mut pos = 0u64;
    let mut out_pos = 0u64;
    let mut undo = if record_undo {
        Vec::with_capacity(ops.len())
    } else {
        Vec::new()
    };
    for op in ops {
        let gap = op.at() - pos; // in order: checked above
        copy(&mut input, &mut output, gap, &mut hashes, &mut buf)?;
        pos += gap;
        out_pos = out_pos.checked_add(gap).ok_or(PatchError::Invalid)?;
        match op {
            Op::Replace { old, new, .. } => {
                let mut found = vec![0u8; old.len()];
                input.read_exact(&mut found)?;
                hashes.0.update(&found);
                if found != *old {
                    return Err(PatchError::Changed);
                }
                output.write_all(new)?;
                hashes.1.update(new);
                if record_undo {
                    undo.push(Op::Replace {
                        at: out_pos,
                        old: new.clone(),
                        new: old.clone(),
                    });
                }
                pos += old.len() as u64;
                out_pos = out_pos
                    .checked_add(new.len() as u64)
                    .ok_or(PatchError::Invalid)?;
            }
            Op::Insert { bytes, .. } => {
                output.write_all(bytes)?;
                hashes.1.update(bytes);
                if record_undo {
                    undo.push(Op::Remove {
                        at: out_pos,
                        len: bytes.len() as u64,
                    });
                }
                out_pos = out_pos
                    .checked_add(bytes.len() as u64)
                    .ok_or(PatchError::Invalid)?;
            }
            Op::Remove { len, .. } => {
                if record_undo {
                    let len_usize = usize::try_from(*len).map_err(|_| PatchError::Invalid)?;
                    if len_usize > MAX_REMOVE {
                        return Err(PatchError::Invalid);
                    }
                    let mut removed = vec![0u8; len_usize];
                    input.read_exact(&mut removed)?;
                    hashes.0.update(&removed);
                    undo.push(Op::Insert {
                        at: out_pos,
                        bytes: removed,
                    });
                } else {
                    skip_and_hash(&mut input, *len, &mut hashes.0, &mut buf)?;
                }
                pos += len;
            }
        }
    }
    copy(&mut input, &mut output, len - pos, &mut hashes, &mut buf)?;
    // The input must end where it was measured: a file that grew meanwhile is not the one read.
    let mut extra = [0u8; 1];
    if input.read(&mut extra)? != 0 {
        return Err(PatchError::Changed);
    }
    output.flush()?;
    Ok(Applied {
        before_sha256: crate::digest::hex(&hashes.0.finalize()),
        after_sha256: crate::digest::hex(&hashes.1.finalize()),
        undo,
    })
}

/// `ops` applied to bytes in memory.
pub(super) fn apply_to(bytes: &[u8], ops: &[Op]) -> Result<Vec<u8>, PatchError> {
    let mut growth = 0i64;
    for op in ops {
        let g = op.growth().ok_or(PatchError::Invalid)?;
        growth = growth.checked_add(g).ok_or(PatchError::Invalid)?;
    }
    let capacity = bytes
        .len()
        .saturating_add(usize::try_from(growth.max(0)).unwrap_or(0));
    let mut out = Vec::with_capacity(capacity.min(bytes.len().saturating_add(MAX_REMOVE)));
    apply(bytes, bytes.len() as u64, ops, &mut out)?;
    Ok(out)
}

fn copy<R: Read, W: Write>(
    input: &mut R,
    output: &mut W,
    mut n: u64,
    hashes: &mut (Sha256, Sha256),
    buf: &mut [u8],
) -> Result<(), PatchError> {
    while n > 0 {
        let want = usize::try_from(n.min(buf.len() as u64)).unwrap_or(buf.len());
        let chunk = &mut buf[..want];
        input.read_exact(chunk)?;
        hashes.0.update(&*chunk);
        hashes.1.update(&*chunk);
        output.write_all(chunk)?;
        n -= want as u64;
    }
    Ok(())
}

fn skip_and_hash<R: Read>(
    input: &mut R,
    mut n: u64,
    hash: &mut Sha256,
    buf: &mut [u8],
) -> Result<(), PatchError> {
    while n > 0 {
        let want = usize::try_from(n.min(buf.len() as u64)).unwrap_or(buf.len());
        let chunk = &mut buf[..want];
        input.read_exact(chunk)?;
        hash.update(&*chunk);
        n -= want as u64;
    }
    Ok(())
}

/// Bytes as lower-case hex in the journal, deserialized via a [`serde::de::Visitor`] so both
/// borrowed (`from_str`) and streaming (`from_reader`) deserializers work with a strict size cap.
mod hex_bytes {
    use std::fmt;

    use serde::{Deserializer, Serializer, de::Visitor};

    use super::MAX_REMOVE;

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&crate::digest::hex(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        struct HexVisitor;

        impl Visitor<'_> for HexVisitor {
            type Value = Vec<u8>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a lower-case hex string")
            }

            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Self::Value, E> {
                if !text.len().is_multiple_of(2) {
                    return Err(E::custom("odd hex length"));
                }
                if text.len() / 2 > MAX_REMOVE {
                    return Err(E::custom("hex payload too large"));
                }
                let digit = |c: u8| match c {
                    b'0'..=b'9' => Ok(c - b'0'),
                    b'a'..=b'f' => Ok(c - b'a' + 10),
                    _ => Err(E::custom("not lower-case hex")),
                };
                text.as_bytes()
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| Ok((digit(pair[0])? << 4) | digit(pair[1])?))
                    .collect()
            }
        }

        d.deserialize_str(HexVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replace(at: u64, old: &[u8], new: &[u8]) -> Op {
        Op::Replace {
            at,
            old: old.to_vec(),
            new: new.to_vec(),
        }
    }

    #[test]
    fn applies_and_takes_back() {
        let input = b"0123456789".to_vec();
        let ops = vec![
            replace(1, b"12", b"ab"),
            Op::Insert {
                at: 5,
                bytes: b"XYZ".to_vec(),
            },
            Op::Remove { at: 7, len: 2 },
            Op::Insert {
                at: 10,
                bytes: b"!".to_vec(),
            },
        ];
        let mut out = Vec::new();
        let applied = apply(&input[..], 10, &ops, &mut out).unwrap();
        assert_eq!(out, b"0ab34XYZ569!");
        assert_eq!(applied.before_sha256, crate::digest::sha256_hex(&input));
        assert_eq!(applied.after_sha256, crate::digest::sha256_hex(&out));

        let mut back = Vec::new();
        let undone =
            apply_without_undo(&out[..], out.len() as u64, &applied.undo, &mut back).unwrap();
        assert_eq!(back, input);
        assert_eq!(undone.before_sha256, applied.after_sha256);
        assert_eq!(undone.after_sha256, applied.before_sha256);
        assert!(undone.undo.is_empty());
    }

    #[test]
    fn refuses_changed_input() {
        let ops = vec![replace(1, b"12", b"ab")];
        assert!(matches!(
            apply(&b"0x23"[..], 4, &ops, Vec::new()),
            Err(PatchError::Changed)
        ));
        // Shorter or longer than measured.
        assert!(matches!(
            apply(&b"01"[..], 4, &[], Vec::new()),
            Err(PatchError::Changed)
        ));
        assert!(matches!(
            apply(&b"012345"[..], 4, &[], Vec::new()),
            Err(PatchError::Changed)
        ));
    }

    #[test]
    fn refuses_lists_out_of_order_or_overlapping_or_too_many() {
        let overlapping = [replace(1, b"12", b"ab"), replace(2, b"2", b"x")];
        assert!(matches!(check(&overlapping, 10), Err(PatchError::Invalid)));
        let backwards = [replace(5, b"5", b"x"), replace(1, b"1", b"y")];
        assert!(matches!(check(&backwards, 10), Err(PatchError::Invalid)));
        let past_end = [replace(9, b"90", b"xy")];
        assert!(matches!(check(&past_end, 10), Err(PatchError::Invalid)));
        let uneven = [replace(1, b"1", b"xy")];
        assert!(matches!(check(&uneven, 10), Err(PatchError::Invalid)));
        let two_inserts = [
            Op::Insert {
                at: 3,
                bytes: vec![1],
            },
            Op::Insert {
                at: 3,
                bytes: vec![2],
            },
        ];
        assert!(matches!(check(&two_inserts, 10), Err(PatchError::Invalid)));
        let too_many: Vec<Op> = (0..=(MAX_OPS as u64))
            .map(|at| replace(at, b"a", b"b"))
            .collect();
        assert!(matches!(
            check(&too_many, (MAX_OPS + 10) as u64),
            Err(PatchError::Invalid)
        ));
    }

    #[test]
    fn lists_survive_the_journal_including_from_reader() {
        let ops = vec![
            replace(1, &[0, 255], &[16, 1]),
            Op::Remove { at: 9, len: 4 },
            Op::Insert {
                at: 20,
                bytes: vec![0xab],
            },
        ];
        let json = serde_json::to_string(&ops).unwrap();
        assert!(json.contains("\"old\":\"00ff\""), "{json}");
        assert_eq!(serde_json::from_str::<Vec<Op>>(&json).unwrap(), ops);
        assert_eq!(
            serde_json::from_reader::<_, Vec<Op>>(json.as_bytes()).unwrap(),
            ops
        );
        assert!(
            serde_json::from_str::<Vec<Op>>(r#"[{"op":"insert","at":0,"bytes":"0g"}]"#).is_err()
        );
    }
}
