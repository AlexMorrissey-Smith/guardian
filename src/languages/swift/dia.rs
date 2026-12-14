//! Reads the Swift compiler's serialized diagnostics (`.dia`), the files it writes beside each
//! compiled file. A cached file isn't compiled again, so its warnings aren't printed again, but
//! its `.dia` still holds them: reading every `.dia` gives a warm build's whole set.
//!
//! The format is clang's: an LLVM bitstream after the magic `DIAG`, with one `DIAG` block per
//! diagnostic (notes nested inside), and records naming files and categories by number. Only what
//! guardian needs is read; anything malformed ends the read with what was found so far.

/// One diagnostic: where, how severe, its group (`ActorIsolatedCall`), and its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub is_error: bool,
    pub group: Option<String>,
    pub message: String,
}

const MAGIC: &[u8; 4] = b"DIAG";
const BLOCK_INFO: u64 = 0;
const BLOCK_DIAG: u64 = 9;
const RECORD_DIAG: u64 = 2;
const RECORD_CATEGORY: u64 = 5;
const RECORD_FILENAME: u64 = 6;
const SET_BLOCK_ID: u64 = 1;
const SEVERITY_WARNING: u64 = 2;
const SEVERITY_ERROR: u64 = 3;
const SEVERITY_FATAL: u64 = 4;
/// More elements than any real `.dia` file has; a bound on every loop over the stream.
const ELEMENTS_MAX: usize = 10_000_000;
/// More nested blocks than any real file has.
const DEPTH_MAX: usize = 64;

/// How one operand of an abbreviated record is encoded.
#[derive(Debug, Clone, Copy)]
enum Operand {
    Literal(u64),
    Fixed(u32),
    Vbr(u32),
    Array,
    Char6,
    Blob,
}

#[derive(Debug, Clone, Copy, Default)]
struct Bits<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Bits<'a> {
    fn read(&mut self, width: u32) -> Option<u64> {
        if width > 64 {
            return None;
        }
        let mut value = 0u64;
        for bit in 0..width {
            let byte = *self.bytes.get(self.position / 8)?;
            let set = (byte >> (self.position % 8)) & 1;
            value |= u64::from(set) << bit;
            self.position += 1;
        }
        Some(value)
    }

    fn vbr(&mut self, width: u32) -> Option<u64> {
        if !(2..=32).contains(&width) {
            return None;
        }
        let high = 1u64 << (width - 1);
        let mut value = 0u64;
        for shift in (0..64).step_by(usize::try_from(width - 1).ok()?) {
            let chunk = self.read(width)?;
            value |= (chunk & (high - 1)).checked_shl(u32::try_from(shift).ok()?)?;
            if chunk & high == 0 {
                return Some(value);
            }
        }
        None
    }

    fn align(&mut self) {
        self.position = self.position.div_ceil(32) * 32;
    }

    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        if !self.position.is_multiple_of(8) {
            return None;
        }
        let start = self.position / 8;
        let slice = self.bytes.get(start..start.checked_add(count)?)?;
        self.position += count * 8;
        Some(slice)
    }
}

/// A record: its code, its numbers, and its blob if it has one.
#[derive(Debug, Default)]
struct Record<'a> {
    code: u64,
    values: Vec<u64>,
    blob: &'a [u8],
}

/// The state of one open block.
#[derive(Debug)]
struct Block {
    id: u64,
    width: u32,
    abbreviations: Vec<Vec<Operand>>,
    /// Inside the block-info block: the block its definitions are for.
    describing: Option<u64>,
}

#[derive(Debug, Default)]
struct Reader {
    files: std::collections::HashMap<u64, String>,
    /// Categories by number: Swift writes a group as `Name@documentation-url`.
    categories: std::collections::HashMap<u64, String>,
    found: Vec<Diagnostic>,
    /// Abbreviations the block-info block defines for each block.
    shared: std::collections::HashMap<u64, Vec<Vec<Operand>>>,
    /// The diagnostic being read, until its block ends: kept only if it is a warning or worse.
    pending: Vec<Option<Diagnostic>>,
}

/// Every warning and error in a `.dia` file's bytes. Malformed bytes give what was read.
pub fn read(bytes: &[u8]) -> Vec<Diagnostic> {
    let Some(stream) = bytes.strip_prefix(MAGIC) else {
        return Vec::new();
    };
    let mut bits = Bits {
        bytes: stream,
        position: 0,
    };
    let mut reader = Reader::default();
    // A read that stops early, at malformed bytes, keeps what it found before them.
    let _complete: Option<()> = reader.run(&mut bits);
    reader.found
}

impl Reader {
    fn run(&mut self, bits: &mut Bits<'_>) -> Option<()> {
        let mut blocks: Vec<Block> = vec![Block {
            id: u64::MAX,
            width: 2,
            abbreviations: Vec::new(),
            describing: None,
        }];
        for _ in 0..ELEMENTS_MAX {
            let block = blocks.last_mut()?;
            let id = bits.read(block.width)?;
            match id {
                0 => {
                    bits.align();
                    let ended = blocks.pop()?;
                    if ended.id == BLOCK_DIAG
                        && let Some(Some(diagnostic)) = self.pending.pop()
                    {
                        self.found.push(diagnostic);
                    }
                    if blocks.is_empty() {
                        return Some(());
                    }
                }
                1 => self.enter(bits, &mut blocks)?,
                2 => {
                    let abbreviation = define(bits)?;
                    let current = blocks.last_mut()?;
                    if current.id == BLOCK_INFO {
                        let target = current.describing?;
                        self.shared.entry(target).or_default().push(abbreviation);
                    } else {
                        current.abbreviations.push(abbreviation);
                    }
                }
                3 => {
                    let record = unabbreviated(bits)?;
                    self.take(blocks.last_mut()?, &record);
                }
                _ => {
                    let index = usize::try_from(id - 4).ok()?;
                    let abbreviation = blocks.last()?.abbreviations.get(index)?.clone();
                    let record = abbreviated(bits, &abbreviation)?;
                    self.take(blocks.last_mut()?, &record);
                }
            }
        }
        None
    }

    /// An `ENTER_SUBBLOCK`: opens the block, with the abbreviations block-info gave it.
    fn enter(&mut self, bits: &mut Bits<'_>, blocks: &mut Vec<Block>) -> Option<()> {
        let block_id = bits.vbr(8)?;
        let width = u32::try_from(bits.vbr(4)?).ok()?;
        bits.align();
        let _length = bits.read(32)?;
        if blocks.len() >= DEPTH_MAX || width == 0 || width > 32 {
            return None;
        }
        if block_id == BLOCK_DIAG {
            self.pending.push(None);
        }
        blocks.push(Block {
            id: block_id,
            width,
            abbreviations: self.shared.get(&block_id).cloned().unwrap_or_default(),
            describing: None,
        });
        Some(())
    }

    /// Keeps what a record says about files, categories and diagnostics.
    fn take(&mut self, block: &mut Block, record: &Record<'_>) {
        if block.id == BLOCK_INFO {
            if record.code == SET_BLOCK_ID {
                block.describing = record.values.first().copied();
            }
            return;
        }
        let text = || String::from_utf8_lossy(record.blob).into_owned();
        match record.code {
            RECORD_FILENAME => {
                if let Some(&id) = record.values.first() {
                    self.files.insert(id, text());
                }
            }
            RECORD_CATEGORY => {
                if let Some(&id) = record.values.first() {
                    self.categories.insert(id, text());
                }
            }
            RECORD_DIAG => self.take_diagnostic(record),
            _ => {}
        }
    }

    /// `[severity, file, line, column, offset, category, flag, length]` and the message.
    fn take_diagnostic(&mut self, record: &Record<'_>) {
        let value = |index: usize| record.values.get(index).copied();
        let (Some(severity), Some(file), Some(line), Some(column)) =
            (value(0), value(1), value(2), value(3))
        else {
            return;
        };
        let is_reported = [SEVERITY_WARNING, SEVERITY_ERROR, SEVERITY_FATAL].contains(&severity);
        let Some(path) = self.files.get(&file) else {
            return;
        };
        let group = value(5)
            .and_then(|category| self.categories.get(&category))
            .and_then(|category| category.split_once('@'))
            .map(|(name, _)| name.to_owned())
            .filter(|name| !name.is_empty());
        let diagnostic = Diagnostic {
            file: path.clone(),
            line: usize::try_from(line).unwrap_or(0).max(1),
            column: usize::try_from(column).unwrap_or(0).max(1),
            is_error: severity != SEVERITY_WARNING,
            group,
            message: String::from_utf8_lossy(record.blob).into_owned(),
        };
        // A note is nested in its diagnostic's block: only the outermost is kept.
        if let Some(slot) = self.pending.last_mut()
            && slot.is_none()
            && is_reported
        {
            *slot = Some(diagnostic);
        }
    }
}

/// A `DEFINE_ABBREV`: its operands.
fn define(bits: &mut Bits<'_>) -> Option<Vec<Operand>> {
    let count = usize::try_from(bits.vbr(5)?).ok()?;
    let mut operands = Vec::new();
    for _ in 0..count.min(ELEMENTS_MAX) {
        if bits.read(1)? == 1 {
            operands.push(Operand::Literal(bits.vbr(8)?));
            continue;
        }
        let operand = match bits.read(3)? {
            1 => Operand::Fixed(u32::try_from(bits.vbr(5)?).ok()?),
            2 => Operand::Vbr(u32::try_from(bits.vbr(5)?).ok()?),
            3 => Operand::Array,
            4 => Operand::Char6,
            5 => Operand::Blob,
            _ => return None,
        };
        operands.push(operand);
    }
    Some(operands)
}

/// An `UNABBREV_RECORD`: a code and its numbers, each a 6-bit VBR.
fn unabbreviated<'a>(bits: &mut Bits<'a>) -> Option<Record<'a>> {
    let code = bits.vbr(6)?;
    let count = usize::try_from(bits.vbr(6)?).ok()?;
    let mut values = Vec::new();
    for _ in 0..count.min(ELEMENTS_MAX) {
        values.push(bits.vbr(6)?);
    }
    Some(Record {
        code,
        values,
        blob: &[],
    })
}

/// A record read through an abbreviation: the first operand is its code.
fn abbreviated<'a>(bits: &mut Bits<'a>, operands: &[Operand]) -> Option<Record<'a>> {
    let mut values = Vec::new();
    let mut blob: &[u8] = &[];
    let mut index = 0;
    while index < operands.len() {
        match operands[index] {
            Operand::Array => {
                let element = *operands.get(index + 1)?;
                let length = usize::try_from(bits.vbr(6)?).ok()?;
                for _ in 0..length.min(ELEMENTS_MAX) {
                    values.push(scalar(bits, element)?);
                }
                index += 2;
                continue;
            }
            Operand::Blob => {
                let length = usize::try_from(bits.vbr(6)?).ok()?;
                bits.align();
                blob = bits.bytes(length)?;
                bits.align();
            }
            scalar_operand @ (Operand::Literal(_)
            | Operand::Fixed(_)
            | Operand::Vbr(_)
            | Operand::Char6) => values.push(scalar(bits, scalar_operand)?),
        }
        index += 1;
    }
    if values.is_empty() {
        return None;
    }
    let code = values.remove(0);
    Some(Record { code, values, blob })
}

fn scalar(bits: &mut Bits<'_>, operand: Operand) -> Option<u64> {
    match operand {
        Operand::Literal(value) => Some(value),
        Operand::Fixed(width) => bits.read(width),
        Operand::Vbr(width) => bits.vbr(width),
        Operand::Char6 => bits.read(6),
        Operand::Array | Operand::Blob => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `.dia` the Swift compiler wrote for a file with one grouped warning and one error.
    #[test]
    fn reads_the_compilers_diagnostics() {
        let bytes = include_bytes!("../../../tests/fixtures/swift/dia/Fixture.dia");
        let found = read(bytes);
        let summary: Vec<(usize, bool, Option<&str>)> = found
            .iter()
            .map(|found| (found.line, found.is_error, found.group.as_deref()))
            .collect();
        assert_eq!(
            summary,
            [
                (5, true, Some("MutableGlobalVariable")),
                (2, false, None),
                (2, false, Some("StrictMemorySafety")),
                (8, true, None),
            ],
            "notes are left out: {found:?}"
        );
        assert!(
            found
                .iter()
                .all(|found| found.file.ends_with("Fixture.swift"))
        );
    }

    /// Random bytes and truncations never panic or loop.
    #[test]
    fn malformed_bytes_end_the_read() {
        use crate::testing::{Random, fuzz_runs, fuzz_seed};
        let real = include_bytes!("../../../tests/fixtures/swift/dia/Fixture.dia");
        assert_eq!(read(b""), []);
        assert_eq!(read(b"DIAG"), []);
        let base = fuzz_seed();
        for run in 0..fuzz_runs() {
            let seed = base.wrapping_add(run);
            let mut random = Random::new(seed);
            let mut bytes = real.to_vec();
            bytes.truncate(4 + random.below(bytes.len() - 3));
            for _ in 0..random.below(8) {
                let at = 4 + random.below(bytes.len().saturating_sub(4).max(1));
                if let Some(byte) = bytes.get_mut(at) {
                    *byte ^= u8::try_from(random.below(256)).unwrap_or(0);
                }
            }
            let found = read(&bytes);
            assert!(found.len() <= real.len(), "GUARDIAN_SEED={seed}");
        }
    }
}
