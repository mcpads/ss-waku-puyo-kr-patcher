use super::address::{AddressSpace, VAddr};
use sh2::{DecodedWord, Instruction, Reference, Sh2, classify_word};
use typed_isa_core::{ReferenceKind, StaticSemantics};

/// A single disassembled line.
#[derive(Debug, Clone)]
pub struct DisasmLine {
    /// Address of this instruction.
    pub addr: VAddr,
    /// Raw 16-bit opcode.
    pub opcode: u16,
    /// Decoded instruction.
    pub instruction: DecodedWord,
    /// PC-relative branch target address, if applicable.
    pub branch_target: Option<VAddr>,
    /// Literal pool reference address, if applicable.
    pub literal_pool_addr: Option<VAddr>,
    /// 32-bit value read from the literal pool, if applicable.
    pub literal_pool_value: Option<u32>,
}

/// Linearly disassemble an address range, decoding every 2-byte word as an instruction.
pub fn disassemble_linear(space: &AddressSpace, start: VAddr, end: VAddr) -> Vec<DisasmLine> {
    let mut lines = Vec::new();
    let mut pc = start;

    while pc < end {
        let Some(opcode) = space.read_u16_be(pc) else {
            break;
        };
        let decoded = classify_word(opcode);
        let instruction = known_instruction(&decoded);
        let branch_target = instruction.and_then(|instruction| instruction.branch_target(pc));
        let literal_pool_addr = instruction.and_then(|instruction| {
            Sh2::semantics(instruction, &pc)
                .ok()?
                .static_references
                .into_iter()
                .find_map(|reference| match (reference.kind, reference.target) {
                    (ReferenceKind::Read, Reference::Memory { address, .. }) => Some(address),
                    _ => None,
                })
        });
        let literal_pool_value = literal_pool_addr.and_then(|a| space.read_u32_be(a));

        lines.push(DisasmLine {
            addr: pc,
            opcode,
            instruction: decoded,
            branch_target,
            literal_pool_addr,
            literal_pool_value,
        });

        pc += 2;
    }

    lines
}

impl std::fmt::Display for DisasmLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:08X}: {:04X}  {}",
            self.addr,
            self.opcode,
            display_decoded_word(&self.instruction)
        )?;

        if let Some(target) = self.branch_target {
            write!(f, "  ; -> 0x{target:08X}")?;
        }

        if let Some(value) = self.literal_pool_value {
            write!(f, "  ; =0x{value:08X}")?;
        }

        Ok(())
    }
}

pub(crate) fn known_instruction(decoded: &DecodedWord) -> Option<&Instruction> {
    match decoded {
        DecodedWord::Instruction(instruction) => Some(instruction),
        DecodedWord::Unknown { .. } => None,
    }
}

pub fn display_decoded_word(decoded: &DecodedWord) -> DecodedWordDisplay<'_> {
    DecodedWordDisplay(decoded)
}

pub struct DecodedWordDisplay<'a>(&'a DecodedWord);

impl std::fmt::Display for DecodedWordDisplay<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            DecodedWord::Instruction(instruction) => std::fmt::Display::fmt(instruction, formatter),
            DecodedWord::Unknown { word } => write!(formatter, ".word   0x{word:04X}"),
        }
    }
}

#[cfg(test)]
#[path = "linear_tests.rs"]
mod tests;
