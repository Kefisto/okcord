use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use std::collections::BTreeSet;

use super::{Image, Ins, NativeMatrix, locate, x64_function};
use crate::components::gpui::surface_transform::Affine;

pub(super) const MATRIX: usize = 0x60;
#[cfg(test)]
const BOUNDS: usize = 0x30;
pub(super) const CLIP: usize = 0x40;
pub(super) const QUAD_BOUNDS: usize = 0xd0;
pub(super) const QUAD_CLIP: usize = 0xe0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Sprite,
    Quad,
}

/// How a build packs the paint operations of a Scene. The fields of a sprite and of a quad are at
/// the same offsets in both, but the quad left the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Record {
    /// 256 bytes that start with a u64 tag. A quad has no tag of its own and fills the record.
    Wide,
    /// 160 bytes with a u32 tag at 4. A quad is in a box the record points to.
    Compact,
}

impl Record {
    pub(super) const LARGEST: usize = 256;
    const BOXED: usize = 8;

    pub(super) fn size(self) -> usize {
        match self {
            Self::Wide => Self::LARGEST,
            Self::Compact => 160,
        }
    }

    /// Offset and size of the tag.
    pub(super) fn tag_field(self) -> (usize, usize) {
        match self {
            Self::Wide => (0, 8),
            Self::Compact => (4, 4),
        }
    }

    /// # Safety
    ///
    /// `record` points to an initialized paint operation of this layout.
    pub(super) unsafe fn tag(self, record: *const u8) -> u64 {
        // SAFETY: every operation of this layout has its tag in this field.
        unsafe {
            match self {
                Self::Wide => record.cast::<u64>().read_unaligned(),
                Self::Compact => u64::from(record.add(4).cast::<u32>().read_unaligned()),
            }
        }
    }

    pub(super) fn kind(self, tag: u64) -> Option<Kind> {
        match (self, tag) {
            (_, 6 | 7) => Some(Kind::Sprite),
            (Self::Wide, 0 | 1) | (Self::Compact, 9) => Some(Kind::Quad),
            _ => None,
        }
    }

    /// Where the fields of this primitive start.
    ///
    /// # Safety
    ///
    /// `record` points to an initialized paint operation of this layout and kind.
    pub(super) unsafe fn fields(self, record: *mut u8, kind: Kind) -> *mut u8 {
        match (self, kind) {
            // SAFETY: the geometry routine reads a boxed quad through this pointer.
            (Self::Compact, Kind::Quad) => unsafe { record.add(Self::BOXED).cast::<*mut u8>().read_unaligned() },
            _ => record,
        }
    }
}

pub(super) struct SpritePaint {
    pub(super) record: Record,
    pub(super) insertion: usize,
    pub(super) geometry: usize,
    pub(super) quads: bool,
}

impl SpritePaint {
    pub(super) fn locate(image: &Image, replay: usize) -> Option<Self> {
        let mut matches = if image.arm64 {
            let body = arm_body(image, replay)?;
            body.iter()
                .filter_map(|&(pc, ins)| target(image, pc, ins))
                .filter_map(|entry| {
                    let body = arm_body(image, entry)?;
                    arm_layer_count(&body)?;
                    let (geometry, quads) = body
                        .iter()
                        .take(70)
                        .filter_map(|&(pc, ins)| target(image, pc, ins))
                        .find_map(|call| arm_matrix_fields(image, call).map(|quads| (call, quads)))?;
                    Some(Self {
                        record: Record::Wide,
                        insertion: entry,
                        geometry,
                        quads,
                    })
                })
                .collect::<Vec<_>>()
        } else {
            let direct = x64_callees(image, replay)?;
            let found = x64_insertions(image, &direct);
            if found.is_empty() {
                // Compact records are replayed one at a time through a helper.
                let nested = direct.iter().filter_map(|&entry| x64_callees(image, entry));
                x64_insertions(image, &nested.flatten().collect())
            } else {
                found
            }
        };
        matches.sort_by_key(|sites| (sites.insertion, sites.geometry));
        matches.dedup_by_key(|sites| (sites.insertion, sites.geometry));
        let [found]: [Self; 1] = matches.try_into().ok()?;
        Some(found)
    }

    // These two sprite records are transformed by Discord's own clipping
    // and draw-order logic. Keep their local bounds and compose into the
    // matrix that both the Scene and compositor consume.
    pub(super) fn project(
        &self,
        tag: u64,
        matrix: NativeMatrix,
        transform: Affine,
        device_scale: f32,
    ) -> Option<NativeMatrix> {
        if !matches!(tag, 6 | 7) {
            return None;
        }
        matrix.after(transform, device_scale)
    }
}

fn x64_callees(image: &Image, entry: usize) -> Option<BTreeSet<usize>> {
    let body = x64_function(image, entry)?;
    Some(body.iter().filter_map(|ins| locate::call_target(image, ins)).collect())
}

fn x64_insertions(image: &Image, entries: &BTreeSet<usize>) -> Vec<SpritePaint> {
    entries
        .iter()
        .filter_map(|&insertion| {
            let body = x64_function(image, insertion)?;
            let record = x64_scene_check(image, &body)?;
            let (geometry, quads) = body
                .iter()
                .take(54)
                .filter_map(|ins| locate::call_target(image, ins))
                .find_map(|call| x64_matrix_fields(image, call, record).map(|quads| (call, quads)))?;
            Some(SpritePaint {
                record,
                insertion,
                geometry,
                quads,
            })
        })
        .collect()
}

// Past the empty-bounds early return, insertion checks the Scene: whether its layer stack is empty,
// or in builds with compact records first whether it is painted in segments.
fn x64_scene_check(image: &Image, code: &[Instruction]) -> Option<Record> {
    let argument = locate::abi(image).0[0];
    let scene = code.iter().take(16).find_map(|ins| {
        (ins.mnemonic() == Mnemonic::Mov && ins.op0_register().is_gpr64() && ins.op1_register() == argument)
            .then_some(ins.op0_register())
    })?;
    let check = |ins: &Instruction| {
        if ins.mnemonic() != Mnemonic::Cmp
            || ins.op0_kind() != OpKind::Memory
            || ins.memory_base() != scene
            || ins.memory_index() != Register::None
        {
            return None;
        }
        match (ins.memory_size().size(), ins.op1_kind()) {
            (8, OpKind::Immediate8to64) if ins.immediate(1) == 0 => Some(Record::Wide),
            (1, OpKind::Immediate8) if ins.immediate(1) == 1 => Some(Record::Compact),
            _ => None,
        }
    };
    // The tag of the record can be loaded in between.
    code.windows(3).take(62).find_map(|ops| {
        let [empty, next, second] = ops else { return None };
        (empty.mnemonic() == Mnemonic::Jle).then(|| check(next).or_else(|| check(second)))?
    })
}

fn x64_matrix_fields(image: &Image, address: usize, record: Record) -> Option<bool> {
    let code = x64_function(image, address)?;
    // The compares are as wide as the tag.
    let small = match record {
        Record::Wide => OpKind::Immediate8to64,
        Record::Compact => OpKind::Immediate8to32,
    };
    let (after, base, operation) = code.windows(7).take(65).enumerate().find_map(|(at, ops)| {
        let [five, _, four, _, translation, _, linear] = ops else {
            return None;
        };
        (five.mnemonic() == Mnemonic::Cmp
            && four.mnemonic() == Mnemonic::Cmp
            && five.op0_register() == four.op0_register()
            && five.op1_kind() == small
            && five.immediate(1) == 5
            && four.op1_kind() == small
            && four.immediate(1) == 4
            && translation.mnemonic() == Mnemonic::Mov
            && translation.op1_kind() == OpKind::Memory
            && translation.memory_displacement64() == (MATRIX + 16) as u64
            && linear.mnemonic() == Mnemonic::Movups
            && linear.op1_kind() == OpKind::Memory
            && linear.memory_displacement64() == MATRIX as u64
            && translation.memory_base() == linear.memory_base())
        .then_some((at + 7, four.op0_register(), linear.memory_base()))
    })?;
    let argument = locate::abi(image).0[1];
    let tag = code.iter().take(24).find(|ins| {
        ins.mnemonic() == Mnemonic::Mov
            && ins.op0_register().is_gpr()
            && ins.op1_kind() == OpKind::Memory
            && [argument, operation].contains(&ins.memory_base())
            && ins.memory_index() == Register::None
    })?;
    if record.tag_field() != (tag.memory_displacement64() as usize, tag.memory_size().size()) {
        return None;
    }
    if record == Record::Compact {
        let clip = code[after..].iter().take(8).find(|ins| x64_advances(ins, operation))?;
        return (clip.immediate(1) == CLIP as u64).then(|| x64_boxed_quad(image, &code, base, operation));
    }
    let tables = code
        .iter()
        .filter(|ins| {
            ins.mnemonic() == Mnemonic::Movzx && ins.op1_kind() == OpKind::Memory && ins.memory_size().size() == 1
        })
        .filter_map(|ins| {
            let table = if ins.memory_index() == base {
                ins.memory_base()
            } else if ins.memory_base() == base {
                ins.memory_index()
            } else {
                return None;
            };
            let anchor = code.iter().find(|lea| {
                lea.next_ip() == ins.ip()
                    && lea.mnemonic() == Mnemonic::Lea
                    && lea.op0_register() == table
                    && lea.is_ip_rel_memory_operand()
            });
            image.read(anchor?.ip_rel_memory_address() as usize, 8)
        });
    checked_quad_fields(tables)
}

fn x64_advances(ins: &Instruction, register: Register) -> bool {
    ins.mnemonic() == Mnemonic::Add
        && ins.op0_register() == register
        && matches!(ins.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64)
}

/// The compact geometry routine jumps to a block per kind. The block of a quad (slot 7, tag 9)
/// follows the box, reads the bounds there and steps to the clip.
fn x64_boxed_quad(image: &Image, code: &[Instruction], kind: Register, operation: Register) -> bool {
    let Some(table) = code.windows(3).find_map(|ops| {
        let [table, entry, sum] = ops else { return None };
        (table.mnemonic() == Mnemonic::Lea
            && table.is_ip_rel_memory_operand()
            && entry.mnemonic() == Mnemonic::Movsxd
            && entry.memory_base() == table.op0_register()
            && entry.memory_index() == kind.full_register()
            && entry.memory_index_scale() == 4
            && sum.mnemonic() == Mnemonic::Add
            && sum.op0_register() == entry.op0_register()
            && sum.op1_register() == table.op0_register())
        .then(|| table.ip_rel_memory_address() as usize)
    }) else {
        return false;
    };
    let Some(block) = image
        .try_read_i32(table + 7 * 4)
        .and_then(|offset| table.checked_add_signed(offset as isize))
        .and_then(|start| code.iter().position(|ins| ins.ip() as usize == start))
    else {
        return false;
    };
    let reads = |ins: &Instruction, op, offset| {
        ins.mnemonic() == op
            && ins.op1_kind() == OpKind::Memory
            && ins.memory_base() == operation
            && ins.memory_index() == Register::None
            && ins.memory_displacement64() == offset as u64
    };
    let block: Vec<_> = code[block..]
        .iter()
        .take_while(|ins| ins.mnemonic() != Mnemonic::Jmp)
        .collect();
    let [follow, rest @ ..] = block.as_slice() else {
        return false;
    };
    reads(follow, Mnemonic::Mov, Record::BOXED)
        && follow.op0_register() == operation
        && rest.iter().any(|ins| reads(ins, Mnemonic::Movups, QUAD_BOUNDS))
        && rest
            .iter()
            .find(|ins| x64_advances(ins, operation))
            .is_some_and(|clip| clip.immediate(1) == QUAD_CLIP as u64)
}

fn arm_body(image: &Image, start: usize) -> Option<Vec<(usize, Ins)>> {
    let (entry, end) = image.function_bounds(start)?;
    (entry == start).then_some(())?;
    locate::decode_arm64(image, entry, end.checked_sub(entry)?).ok()
}

fn target(image: &Image, pc: usize, instruction: Ins) -> Option<usize> {
    let Ins::Bl(target) = instruction else { return None };
    locate::unwrap_arm64_call(image, pc, target)
}

fn arm_layer_count(code: &[(usize, Ins)]) -> Option<usize> {
    let scene = code.iter().take(16).find_map(|&(_, ins)| match ins {
        Ins::MovReg { rd, rm: 0 } => Some(rd),
        _ => None,
    })?;
    code.windows(3).take(55).find_map(|ops| match *ops {
        [
            (_, Ins::BCond { cond: 13, .. }),
            (
                _,
                Ins::Load {
                    rt,
                    rn,
                    offset,
                    size: 8,
                    simd: false,
                    ..
                },
            ),
            (_, Ins::Cbz { rt: tested, .. }),
        ] if rn == scene && rt == tested => usize::try_from(offset).ok(),
        _ => None,
    })
}

fn arm_matrix_fields(image: &Image, address: usize) -> Option<bool> {
    let code = arm_body(image, address)?;
    let tag = code.windows(7).take(40).find_map(|ops| {
        let [
            (
                _,
                Ins::Add {
                    rd: 31,
                    rn: five,
                    imm: -5,
                    flags: true,
                },
            ),
            _,
            (
                _,
                Ins::Add {
                    rd: 31,
                    rn: four,
                    imm: -4,
                    flags: true,
                },
            ),
            _,
            (
                _,
                Ins::Load {
                    rn: linear,
                    offset,
                    size: 16,
                    simd: true,
                    ..
                },
            ),
            _,
            (
                _,
                Ins::Load {
                    rn: translation,
                    offset: tail,
                    size: 8,
                    simd: false,
                    ..
                },
            ),
        ] = ops
        else {
            return None;
        };
        (*offset == MATRIX as i64 && *tail == (MATRIX + 16) as i64 && linear == translation && five == four)
            .then_some(*four)
    })?;
    let tables = code.windows(3).filter_map(|ops| {
        let [
            (
                _,
                Ins::Adrp {
                    rd: page,
                    page: address,
                },
            ),
            (
                _,
                Ins::Add {
                    rd: pointer,
                    rn,
                    imm,
                    flags: false,
                },
            ),
            (
                _,
                Ins::LoadIndexed {
                    rn: table,
                    rm,
                    size: 1,
                    simd: false,
                    ..
                },
            ),
        ] = ops
        else {
            return None;
        };
        if page != rn || pointer != table || *rm != tag {
            return None;
        }
        image.read(address.checked_add_signed(*imm as isize)?, 8)
    });
    checked_quad_fields(tables)
}

/// The native clipping routine dispatches bounds and masks through separate
/// tables. Tags 0 and 1 use the fallback quad entry (table slot 7).
fn checked_quad_fields<'a>(tables: impl Iterator<Item = &'a [u8]>) -> Option<bool> {
    let tables: Vec<_> = tables.collect();
    let sprite_clip = tables.iter().find(|offsets| offsets[4..6] == [CLIP as u8; 2])?;
    let quad_bounds = tables
        .iter()
        .any(|offsets| offsets[7] == QUAD_BOUNDS as u8 && offsets[4..6] == [0; 2]);
    Some(quad_bounds && sprite_clip[7] == QUAD_CLIP as u8)
}

#[test]
fn surface_transform_updates_only_verified_native_sprite_matrix_fields() {
    use super::Replay;
    use crate::components::gpui::surface_transform::{Transform, origin};

    for fixture in ["EQUICORD_TEST_PE", "EQUICORD_TEST_ELF", "EQUICORD_TEST_MACHO"] {
        let Some((_memory, image)) = crate::utils::image::testing::load(fixture) else {
            continue;
        };
        let replay = Replay::locate(&image).unwrap();
        let sites = SpritePaint::locate(&image, replay.entry)
            .unwrap_or_else(|| panic!("{fixture}: native sprite geometry unavailable"));
        assert_eq!(
            sites.record.size(),
            replay.operation_size,
            "{fixture}: paint record size"
        );
        assert_ne!(sites.insertion, sites.geometry);
        assert!(sites.quads, "{fixture}: native quad geometry unavailable");

        let transform = Transform::parse("scaleX(.5)")
            .unwrap()
            .at([100.0, 20.0, 40.0, 12.0], origin("right center").unwrap())
            .unwrap();
        for tag in [6u64, 7u64, 11u64] {
            let mut op = [0u8; Record::LARGEST];
            let (at, size) = sites.record.tag_field();
            op[at..at + size].copy_from_slice(&tag.to_ne_bytes()[..size]);
            assert_eq!(unsafe { sites.record.tag(op.as_ptr()) }, tag);
            op[BOUNDS..BOUNDS + 4].copy_from_slice(&100.0f32.to_ne_bytes());
            op[CLIP..CLIP + 4].copy_from_slice(&93.0f32.to_ne_bytes());
            let original = NativeMatrix {
                rotation_scale: [[1.0, 0.0], [0.0, 1.0]],
                translation: [4.0, 2.0],
            };
            // SAFETY: these bytes reproduce the checked native matrix slot.
            unsafe {
                op.as_mut_ptr()
                    .add(MATRIX)
                    .cast::<NativeMatrix>()
                    .write_unaligned(original)
            };
            let before = op;
            let result = sites.project(tag, original, transform, 2.0);
            if tag == 11 {
                assert!(result.is_none());
                assert_eq!(op, before);
                continue;
            }
            let projected = result.unwrap();
            unsafe {
                op.as_mut_ptr()
                    .add(MATRIX)
                    .cast::<NativeMatrix>()
                    .write_unaligned(projected)
            };
            assert_eq!(op[..MATRIX], before[..MATRIX]);
            assert_eq!(op[MATRIX + 24..], before[MATRIX + 24..]);
            let projected = unsafe { op.as_ptr().add(MATRIX).cast::<NativeMatrix>().read_unaligned() };
            assert_eq!(
                projected,
                NativeMatrix {
                    rotation_scale: [[0.5, 0.0], [0.0, 1.0]],
                    translation: [142.0, 2.0]
                }
            );
        }
    }
}
