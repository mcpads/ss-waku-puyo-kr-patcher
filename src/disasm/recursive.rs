use std::collections::{HashSet, VecDeque};

use super::address::{AddressSpace, VAddr};
use super::analysis::{AnalysisDb, XRef, XRefKind};
use super::linear::{DisasmLine, known_instruction};
use sh2::{Instruction, Location, Reference, Register, Sh2, classify_word};
use typed_isa_core::{AccessKind, ControlAction, ControlTarget, ReferenceKind, StaticSemantics};

/// Recursive (control-flow-following) disassembler.
///
/// Starting from entry points, follows all reachable code paths, correctly
/// handling delay slots, literal pool references, and indirect calls.
pub struct RecursiveDisassembler<'a> {
    space: &'a AddressSpace,
    db: AnalysisDb,
    queue: VecDeque<VAddr>,
    visited: HashSet<VAddr>,
}

impl<'a> RecursiveDisassembler<'a> {
    pub fn new(space: &'a AddressSpace) -> Self {
        Self {
            space,
            db: AnalysisDb::new(),
            queue: VecDeque::new(),
            visited: HashSet::new(),
        }
    }

    /// Add an entry point to analyze (e.g. 1st Read Address, interrupt vectors).
    pub fn add_entry_point(&mut self, addr: VAddr, name: Option<String>) {
        self.db.mark_function(addr, name);
        self.queue.push_back(addr);
    }

    /// Run the recursive disassembly until the queue is exhausted.
    pub fn run(mut self) -> AnalysisDb {
        while let Some(addr) = self.queue.pop_front() {
            if self.visited.contains(&addr) {
                continue;
            }
            self.analyze_block(addr);
        }
        self.db
    }

    /// Run with aggressive entry point discovery: after initial pass,
    /// scan literal pool values for code-like addresses and re-run.
    pub fn run_deep(mut self) -> AnalysisDb {
        // First pass: normal recursive disassembly
        while let Some(addr) = self.queue.pop_front() {
            if self.visited.contains(&addr) {
                continue;
            }
            self.analyze_block(addr);
        }

        // Second pass: discover new entry points from literal pool values
        // that look like code addresses but weren't reached.
        loop {
            let new_entries: Vec<VAddr> = self
                .db
                .literal_pool_values
                .values()
                .filter(|&&v| is_plausible_code_addr(v) && !self.visited.contains(&v))
                .copied()
                .collect();

            if new_entries.is_empty() {
                break;
            }

            for addr in new_entries {
                if !self.visited.contains(&addr) {
                    self.db.mark_function(addr, None);
                    self.queue.push_back(addr);
                }
            }

            while let Some(addr) = self.queue.pop_front() {
                if self.visited.contains(&addr) {
                    continue;
                }
                self.analyze_block(addr);
            }
        }

        self.db
    }

    /// Analyze a basic block starting at `start`, following fall-through and
    /// queuing branch targets.
    fn analyze_block(&mut self, start: VAddr) {
        let mut pc = start;

        loop {
            if self.visited.contains(&pc) {
                break;
            }
            self.visited.insert(pc);

            let Some(opcode) = self.space.read_u16_be(pc) else {
                break;
            };
            let decoded = classify_word(opcode);
            let Some(instruction) = known_instruction(&decoded) else {
                break;
            };

            self.db.mark_code(pc);

            let Ok(semantics) = Sh2::semantics(instruction, &pc) else {
                break;
            };
            let branch_target = match &semantics.control_flow.action {
                ControlAction::Transfer {
                    target: ControlTarget::Direct(target),
                }
                | ControlAction::LinkedTransfer {
                    target: ControlTarget::Direct(target),
                    ..
                } => Some(*target),
                _ => None,
            };
            let literal_pool_addr = semantics.static_references.iter().find_map(|reference| {
                match (reference.kind, reference.target) {
                    (ReferenceKind::Read, Reference::Memory { address, .. }) => Some(address),
                    _ => None,
                }
            });
            let literal_pool_value = literal_pool_addr.and_then(|a| self.space.read_u32_be(a));

            // Record literal pool reference.
            if let Some(pool_addr) = literal_pool_addr
                && let Some(value) = literal_pool_value
            {
                self.db.mark_literal_pool(pool_addr, value);
                self.db.add_xref(XRef {
                    from: pc,
                    to: pool_addr,
                    kind: XRefKind::LiteralPoolRef,
                });

                // If the literal pool value looks like a code address, record indirect ref.
                if is_plausible_code_addr(value) {
                    self.db.add_xref(XRef {
                        from: pool_addr,
                        to: value,
                        kind: XRefKind::IndirectRef,
                    });
                }
            }

            let line = DisasmLine {
                addr: pc,
                opcode,
                instruction: decoded,
                branch_target,
                literal_pool_addr,
                literal_pool_value,
            };
            self.db.instructions.insert(pc, line);

            let control_flow = &semantics.control_flow;
            match &control_flow.action {
                ControlAction::Continue => {
                    let Some(next) = control_flow.fallthrough else {
                        break;
                    };
                    pc = next;
                    continue;
                }

                ControlAction::Transfer { target } => {
                    if let Some(delay_slot) = &control_flow.delay_slot {
                        self.decode_delay_slot(delay_slot.point);
                    }

                    match target {
                        ControlTarget::Direct(target) => {
                            self.db.add_xref(XRef {
                                from: pc,
                                to: *target,
                                kind: if control_flow.fallthrough.is_some() {
                                    XRefKind::ConditionalBranch
                                } else {
                                    XRefKind::Branch
                                },
                            });
                            self.enqueue(*target);
                        }
                        ControlTarget::Indirect(_) => {
                            if let Instruction::Jmp { rm } = instruction
                                && let Some(target) = self.resolve_register_target(pc, *rm)
                            {
                                self.db.add_xref(XRef {
                                    from: pc,
                                    to: target,
                                    kind: XRefKind::Branch,
                                });
                                self.enqueue(target);
                            }
                        }
                    }

                    if let Some(next) = control_flow.fallthrough {
                        pc = next;
                        continue;
                    }
                    break;
                }

                ControlAction::LinkedTransfer {
                    target,
                    return_site,
                } => {
                    if let Some(delay_slot) = &control_flow.delay_slot {
                        self.decode_delay_slot(delay_slot.point);
                    }

                    let target = match target {
                        ControlTarget::Direct(target) => Some(*target),
                        ControlTarget::Indirect(_) => {
                            if let Instruction::Jsr { rm } = instruction {
                                self.resolve_register_target(pc, *rm)
                            } else {
                                None
                            }
                        }
                    };
                    if let Some(target) = target {
                        self.db.mark_function(target, None);
                        self.db.add_xref(XRef {
                            from: pc,
                            to: target,
                            kind: XRefKind::Call,
                        });
                        self.enqueue(target);
                    }

                    pc = *return_site;
                    continue;
                }

                ControlAction::Return { .. } | ControlAction::ExceptionReturn { .. } => {
                    if let Some(delay_slot) = &control_flow.delay_slot {
                        self.decode_delay_slot(delay_slot.point);
                    }
                    break;
                }

                ControlAction::Boundary(_) => break,
            }
        }
    }

    /// Decode and record the instruction at a semantic delay-slot point.
    fn decode_delay_slot(&mut self, delay_pc: VAddr) {
        if self.visited.contains(&delay_pc) {
            return;
        }
        self.visited.insert(delay_pc);

        if let Some(opcode) = self.space.read_u16_be(delay_pc) {
            let decoded = classify_word(opcode);
            let Some(instruction) = known_instruction(&decoded) else {
                return;
            };
            self.db.mark_code(delay_pc);

            let literal_pool_addr = Sh2::semantics(instruction, &delay_pc)
                .ok()
                .and_then(|semantics| {
                    semantics.static_references.into_iter().find_map(|reference| {
                        match (reference.kind, reference.target) {
                            (ReferenceKind::Read, Reference::Memory { address, .. }) => {
                                Some(address)
                            }
                            _ => None,
                        }
                    })
                });
            let literal_pool_value = literal_pool_addr.and_then(|a| self.space.read_u32_be(a));

            if let Some(pool_addr) = literal_pool_addr
                && let Some(value) = literal_pool_value
            {
                self.db.mark_literal_pool(pool_addr, value);
                self.db.add_xref(XRef {
                    from: delay_pc,
                    to: pool_addr,
                    kind: XRefKind::LiteralPoolRef,
                });
            }

            let line = DisasmLine {
                addr: delay_pc,
                opcode,
                instruction: decoded,
                branch_target: None,
                literal_pool_addr,
                literal_pool_value,
            };
            self.db.instructions.insert(delay_pc, line);
        }
    }

    /// Try to resolve `JSR @Rm` / `JMP @Rm` by backtracking to find a
    /// `MOV.L @(disp,PC), Rm` that loaded the register.
    fn resolve_register_target(&self, jsr_pc: VAddr, target_reg: Register) -> Option<VAddr> {
        // Search backwards up to 20 instructions (40 bytes).
        for offset in (2..=40).step_by(2) {
            let check_addr = jsr_pc.checked_sub(offset)?;

            if let Some(line) = self.db.instructions.get(&check_addr) {
                match known_instruction(&line.instruction) {
                    Some(Instruction::MovLPcRel { rn, .. }) if *rn == target_reg => {
                        return line.literal_pool_value;
                    }
                    Some(instruction) => {
                        if instruction_may_clobber_register(instruction, target_reg) {
                            return None; // register overwritten by something else
                        }
                    }
                    None => return None,
                }
            }
        }
        None
    }

    fn enqueue(&mut self, addr: VAddr) {
        if !self.visited.contains(&addr) {
            self.queue.push_back(addr);
        }
    }
}

/// Check if a value looks like a plausible code address in Work RAM High.
fn is_plausible_code_addr(addr: VAddr) -> bool {
    (0x0600_0000..0x0610_0000).contains(&addr) && addr.is_multiple_of(2)
}

/// Conservatively invalidate a literal-derived indirect target.
///
/// This is local disassembly policy, not a shared SH-2 execution-state model.
fn instruction_may_clobber_register(instruction: &Instruction, register: Register) -> bool {
    Sh2::semantics(instruction, &0)
        .map(|semantics| {
            semantics.location_accesses.iter().any(|access| {
                access.kind == AccessKind::Write
                    && access.location == Location::Register(register)
            })
        })
        .unwrap_or(true)
}

#[cfg(test)]
#[path = "recursive_tests.rs"]
mod tests;
