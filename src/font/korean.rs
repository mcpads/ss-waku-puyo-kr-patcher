//! 한글 글리프 생성 (fontdue 기반).
//!
//! TTF/OTF 폰트에서 한글 글자를 16×16 캔버스에 렌더링한 후,
//! FONT16B.CEL Zone C 인터리브 포맷의 4bpp 8×8 타일로 인코딩.

use anyhow::ensure;
use fontdue::{Font, FontSettings};

/// 16×16 글리프 캔버스 크기
const CANVAS: usize = 16;
/// 8×8 4bpp 타일 1개 = 32 바이트
pub const TILE_BYTES: usize = 32;
/// 16×16 글리프 1개 = 4 타일 = 128 바이트
const GLYPH_BYTES: usize = 4 * TILE_BYTES;

/// Zone C 시작 타일 인덱스 (charmap tile_offset)
pub const ZONE_C_TILE_OFFSET: u16 = 768;
/// Zone C 128-타일 블록당 글리프 수
pub const GLYPHS_PER_BLOCK: usize = 32;
/// 인터리브 블록 크기 (타일 수)
pub const BLOCK_SIZE: usize = 128;

/// TTF/OTF 폰트 로드
pub fn load_font(ttf_data: &[u8]) -> anyhow::Result<Font> {
    Font::from_bytes(
        ttf_data,
        FontSettings {
            scale: CANVAS as f32,
            ..FontSettings::default()
        },
    )
    .map_err(|e| anyhow::anyhow!("폰트 로드 실패: {}", e))
}

/// 단일 문자를 16×16 캔버스에 렌더링 → 256바이트 커버리지 비트맵
pub fn render_glyph(font: &Font, ch: char, font_size: f32) -> [u8; 256] {
    if ch == '…' {
        return render_compact_ellipsis();
    }

    let (metrics, raster) = font.rasterize(ch, font_size);
    let mut canvas = [0u8; CANVAS * CANVAS];

    if metrics.width == 0 || metrics.height == 0 {
        return canvas;
    }

    let (y_offset, x_offset) = if let Some(lm) = font.horizontal_line_metrics(font_size) {
        let ascent = lm.ascent as i32;
        let baseline = (CANVAS as i32 + ascent) / 2;
        let y = (baseline - metrics.ymin - metrics.height as i32).max(0) as usize;
        let x = ((CANVAS as i32 - metrics.width as i32) / 2).max(0) as usize;
        (y, x)
    } else {
        (
            CANVAS.saturating_sub(metrics.height) / 2,
            CANVAS.saturating_sub(metrics.width) / 2,
        )
    };

    for row in 0..metrics.height {
        for col in 0..metrics.width {
            let cy = y_offset + row;
            let cx = x_offset + col;
            if cy < CANVAS && cx < CANVAS {
                canvas[cy * CANVAS + cx] = raster[row * metrics.width + col];
            }
        }
    }

    canvas
}

/// 전각 한 셀 안에 `...` 모양을 유지하는 말줄임표.
///
/// TTF의 U+2026은 세 점 사이가 넓어 실제 320×224 화면에서 `. . .`처럼
/// 보인다. 2×2 점 세 개를 한 픽셀 간격으로 배치해 타일 수와 가독성을
/// 함께 고정한다.
fn render_compact_ellipsis() -> [u8; 256] {
    let mut canvas = [0u8; CANVAS * CANVAS];
    for x in [4usize, 7, 10] {
        for y in 10..=11 {
            canvas[y * CANVAS + x] = u8::MAX;
            canvas[y * CANVAS + x + 1] = u8::MAX;
        }
    }
    canvas
}

/// 렌더링 모드
#[derive(Clone, Copy, Debug)]
pub enum RenderMode {
    /// 아웃라인 모드 (원본 FONT16B.CEL 팔레트 매칭)
    /// 내부=6(흰색), 윤곽=1(검정), AA=2-5
    Outline,
    /// 그레이스케일 (coverage / 17)
    Grayscale,
    /// 바이너리 (threshold → 6)
    BinaryFill,
}

/// 커버리지 → 팔레트 인덱스 변환 (아웃라인 모드)
///
/// 게임 팔레트 (FONT16B.CEL 원본 분석):
///   12=배경(파란색), 1=외곽선(검정), 7=채움(흰색), 2-6=AA 중간값
fn coverage_to_palette_outline(coverage: &[u8; 256]) -> [u8; 256] {
    // Step 1: 이진 내부 영역
    let mut interior = [false; 256];
    for (i, &c) in coverage.iter().enumerate() {
        interior[i] = c >= 96;
    }

    // Step 2: 8방향 2px 팽창 → 윤곽 영역
    let mut dilated = [false; 256];
    for y in 0..CANVAS {
        for x in 0..CANVAS {
            if interior[y * CANVAS + x] {
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        let ny = y as i32 + dy;
                        let nx = x as i32 + dx;
                        if (0..CANVAS as i32).contains(&ny)
                            && (0..CANVAS as i32).contains(&nx)
                        {
                            dilated[ny as usize * CANVAS + nx as usize] = true;
                        }
                    }
                }
            }
        }
    }

    // Step 3: 팔레트 인덱스 할당 (원본 FONT16B.CEL 팔레트 매칭)
    let mut pal = [12u8; 256]; // 배경 = palette 12 (대사창 파란색)
    for i in 0..256 {
        if interior[i] {
            pal[i] = 7; // 채움 (흰색)
        } else if dilated[i] {
            let c = coverage[i];
            if c > 64 {
                pal[i] = 5;
            } else if c > 0 {
                pal[i] = 3;
            } else {
                pal[i] = 1; // 윤곽 (검정)
            }
        }
    }
    pal
}

fn coverage_to_palette_grayscale(coverage: &[u8; 256]) -> [u8; 256] {
    let mut pal = [0u8; 256];
    for (i, &c) in coverage.iter().enumerate() {
        pal[i] = c / 17;
    }
    pal
}

fn coverage_to_palette_binary(coverage: &[u8; 256]) -> [u8; 256] {
    let mut pal = [0u8; 256];
    for (i, &c) in coverage.iter().enumerate() {
        pal[i] = if c >= 96 { 6 } else { 0 };
    }
    pal
}

/// 커버리지 → 팔레트 변환 (모드 선택)
pub fn coverage_to_palette(coverage: &[u8; 256], mode: RenderMode) -> [u8; 256] {
    match mode {
        RenderMode::Outline => coverage_to_palette_outline(coverage),
        RenderMode::Grayscale => coverage_to_palette_grayscale(coverage),
        RenderMode::BinaryFill => coverage_to_palette_binary(coverage),
    }
}

/// 16×16 팔레트 인덱스 → 4개 8×8 4bpp 타일 (TL, TR, BL, BR 순서)
///
/// 각 타일 = 32 바이트, high nibble = 왼쪽 픽셀, low nibble = 오른쪽 픽셀
pub fn palette_to_tiles(palette: &[u8; 256]) -> [u8; GLYPH_BYTES] {
    let mut tiles = [0u8; GLYPH_BYTES];
    // TL(0,0), TR(0,8), BL(8,0), BR(8,8) 순서
    let quadrants: [(usize, usize); 4] = [(0, 0), (0, 8), (8, 0), (8, 8)];

    for (qi, &(row_off, col_off)) in quadrants.iter().enumerate() {
        let base = qi * TILE_BYTES;
        for row in 0..8 {
            for col_pair in 0..4 {
                let col = col_pair * 2;
                let hi = palette[(row_off + row) * CANVAS + col_off + col];
                let lo = palette[(row_off + row) * CANVAS + col_off + col + 1];
                tiles[base + row * 4 + col_pair] = (hi << 4) | lo;
            }
        }
    }
    tiles
}

/// 문자 목록에 대해 4bpp 타일 데이터 생성 (Outline 모드)
pub fn generate_tiles(
    font: &Font,
    chars: &[char],
    font_size: f32,
) -> Vec<(char, [u8; GLYPH_BYTES])> {
    generate_tiles_with_mode(font, chars, font_size, RenderMode::Outline)
}

/// 지정 모드로 4bpp 타일 데이터 생성
pub fn generate_tiles_with_mode(
    font: &Font,
    chars: &[char],
    font_size: f32,
    mode: RenderMode,
) -> Vec<(char, [u8; GLYPH_BYTES])> {
    chars
        .iter()
        .map(|&ch| {
            let coverage = render_glyph(font, ch, font_size);
            let palette = coverage_to_palette(&coverage, mode);
            let tiles = palette_to_tiles(&palette);
            (ch, tiles)
        })
        .collect()
}

/// Zone C 글리프 인덱스에서 FONT16B.CEL 내 4개 타일의 바이트 오프셋 계산
///
/// Zone C 인터리브 구조:
/// - 128타일 블록, group=2
/// - 앞 64타일 = [tl_0, tr_0, tl_1, tr_1, ...] (top halves)
/// - 뒤 64타일 = [bl_0, br_0, bl_1, br_1, ...] (bottom halves)
///
/// 반환: (tl_offset, tr_offset, bl_offset, br_offset) 바이트 오프셋
pub fn zone_c_tile_offsets(glyph_index: usize) -> (usize, usize, usize, usize) {
    let block = glyph_index / GLYPHS_PER_BLOCK;
    let local = glyph_index % GLYPHS_PER_BLOCK;

    let block_start_tile = ZONE_C_TILE_OFFSET as usize + block * BLOCK_SIZE;
    let tl_tile = block_start_tile + local * 2;
    let tr_tile = tl_tile + 1;
    let bl_tile = block_start_tile + 64 + local * 2;
    let br_tile = bl_tile + 1;

    (
        tl_tile * TILE_BYTES,
        tr_tile * TILE_BYTES,
        bl_tile * TILE_BYTES,
        br_tile * TILE_BYTES,
    )
}

/// Zone C 글리프 인덱스에 해당하는 타일 코드 (MES에서 참조하는 값)
pub fn zone_c_tile_code(glyph_index: usize) -> u16 {
    let block = glyph_index / GLYPHS_PER_BLOCK;
    let local = glyph_index % GLYPHS_PER_BLOCK;
    ZONE_C_TILE_OFFSET + (block as u16) * (BLOCK_SIZE as u16) + (local as u16) * 2
}

/// 16×16 렌더러가 시작 타일로 안전하게 소비할 수 있는 코드인지 판정.
///
/// Zone C는 128타일 블록의 앞 64타일에 TL/TR 쌍이 놓이며, 짝수 local만
/// 글리프 시작점이다. Zone B는 KR 빌드가 명시적으로 16×16으로 재배치한
/// 쌍만 허용한다. 0x0080은 원본 MES도 사용하는 16×16 공백 셀이다.
pub fn is_16x16_text_tile_start(tile_code: u16) -> bool {
    if tile_code == 0x0080 {
        return true;
    }

    if tile_code >= ZONE_C_TILE_OFFSET {
        let relative = tile_code - ZONE_C_TILE_OFFSET;
        let block = relative as usize / BLOCK_SIZE;
        let local = relative as usize % BLOCK_SIZE;
        let slot = block * GLYPHS_PER_BLOCK + local / 2;
        if local < BLOCK_SIZE / 2 && local.is_multiple_of(2) && slot < 832 {
            return true;
        }
    }

    ZONE_B_16X16_SLOTS
        .iter()
        .any(|&(start, _)| start == tile_code)
}

/// FONT16B.CEL 버퍼에 Zone C 글리프 패치 (인터리브 배치)
///
/// `tiles`는 palette_to_tiles()의 결과: [TL(32), TR(32), BL(32), BR(32)]
pub fn patch_font16b_glyph(
    cel_buf: &mut [u8],
    glyph_index: usize,
    tiles: &[u8; GLYPH_BYTES],
) -> anyhow::Result<()> {
    let (tl_off, tr_off, bl_off, br_off) = zone_c_tile_offsets(glyph_index);
    patch_font16b_at_offsets(cel_buf, tl_off, tr_off, bl_off, br_off, tiles)
}

/// tile code 기반으로 FONT16B.CEL 글리프 패치 (Zone A/B/C 공통)
///
/// 16×16 인터리브: tile_code → TL, +1 → TR, +64 → BL, +65 → BR
pub fn patch_font16b_at_tile(
    cel_buf: &mut [u8],
    tile_code: u16,
    tiles: &[u8; GLYPH_BYTES],
) -> anyhow::Result<()> {
    let tc = tile_code as usize;
    let tl_off = tc * TILE_BYTES;
    let tr_off = (tc + 1) * TILE_BYTES;
    let bl_off = (tc + 64) * TILE_BYTES;
    let br_off = (tc + 65) * TILE_BYTES;
    patch_font16b_at_offsets(cel_buf, tl_off, tr_off, bl_off, br_off, tiles)
}

fn patch_font16b_at_offsets(
    cel_buf: &mut [u8],
    tl_off: usize,
    tr_off: usize,
    bl_off: usize,
    br_off: usize,
    tiles: &[u8; GLYPH_BYTES],
) -> anyhow::Result<()> {
    let max_off = [tl_off, tr_off, bl_off, br_off]
        .iter()
        .copied()
        .max()
        .unwrap()
        + TILE_BYTES;

    ensure!(
        max_off <= cel_buf.len(),
        "patch_font16b: (max_off 0x{:X})이 버퍼 크기 0x{:X}를 초과",
        max_off,
        cel_buf.len()
    );

    cel_buf[tl_off..tl_off + TILE_BYTES].copy_from_slice(&tiles[0..TILE_BYTES]);
    cel_buf[tr_off..tr_off + TILE_BYTES].copy_from_slice(&tiles[TILE_BYTES..TILE_BYTES * 2]);
    cel_buf[bl_off..bl_off + TILE_BYTES].copy_from_slice(&tiles[TILE_BYTES * 2..TILE_BYTES * 3]);
    cel_buf[br_off..br_off + TILE_BYTES].copy_from_slice(&tiles[TILE_BYTES * 3..TILE_BYTES * 4]);

    Ok(())
}

/// Zone B Block 1-4에서 가나 쌍만 사용하는 16×16 tile code 목록 (94개)
///
/// 기호(/, :, +, =, ?, ! 등), 숫자, UI 요소는 보존.
/// 연속 2슬롯(L, L+1)이 모두 히라가나/카타카나/빈칸인 쌍만 수록.
pub const ZONE_B_16X16_SLOTS: &[(u16, usize)] = &[
    // Block 1: 히라가나 (32쌍)
    (256, 1), (258, 1), (260, 1), (262, 1), (264, 1), (266, 1), (268, 1), (270, 1),
    (272, 1), (274, 1), (276, 1), (278, 1), (280, 1), (282, 1), (284, 1), (286, 1),
    (288, 1), (290, 1), (292, 1), (294, 1), (296, 1), (298, 1), (300, 1), (302, 1),
    (304, 1), (306, 1), (308, 1), (310, 1), (312, 1), (314, 1), (316, 1), (318, 1),
    // Block 2: 히라가나 잔여(8쌍) + 카타카나(16쌍) — 기호 구간(400-414) 건너뜀
    (384, 2), (386, 2), (388, 2), (390, 2), (392, 2), (394, 2), (396, 2), (398, 2),
    (416, 2), (418, 2), (420, 2), (422, 2), (424, 2), (426, 2), (428, 2), (430, 2),
    (432, 2), (434, 2), (436, 2), (438, 2), (440, 2), (442, 2), (444, 2), (446, 2),
    // Block 3: 카타카나(24쌍) — 기호(=,*,?,!) 및 UI그래픽(565-575) 건너뜀
    (512, 3), (514, 3), (516, 3), (518, 3), (520, 3), (522, 3), (524, 3), (526, 3),
    (528, 3), (530, 3), (532, 3), (534, 3), (536, 3), (538, 3), (540, 3), (542, 3),
    (544, 3), (546, 3), (548, 3), (550, 3), (552, 3), (554, 3), (556, 3), (558, 3),
    // Block 4: 빈슬롯(14쌍) — 「」()""<>&%♪♥▲▼ + UI프리렌더(688-703) 건너뜀
    (656, 4), (658, 4), (660, 4), (662, 4), (664, 4), (666, 4), (668, 4), (670, 4),
    (672, 4), (674, 4), (676, 4), (678, 4), (680, 4), (682, 4),
];

/// 팔레트 인덱스 → 표시용 그레이스케일 (미리보기 이미지용)
pub fn palette_to_display(palette: &[u8; 256]) -> [u8; 256] {
    let mut display = [0u8; 256];
    let lut: [u8; 16] = [0, 42, 85, 128, 170, 212, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    for (i, &idx) in palette.iter().enumerate() {
        display[i] = lut[idx as usize & 0xF];
    }
    display
}

/// Zone C 회수 가능 슬롯 목록 (히라가나/카타카나/한자 + null 빈 타일 + 미사용 리렌더링)
///
/// 보존 슬롯 21개 (UI 기호, 버튼 등), 사용 중 리렌더링 64개, 비제로 null 6개 제외.
/// null 빈 타일(all-zero) 57개 + 파일 확장 4개(슬롯 824-827) 포함.
/// Zone C 전체 828+4 슬롯 중 734개가 회수 가능.
pub const RECLAIMABLE_SLOTS: &[usize] = &[
    0, 12, 13, 14, 20, 27, 28, 31, 35, 36, 39, 46, 47,
    52, 53, 59, 60, 62, 63, 66, 67, 71, 74, 75, 76, 83, 84,
    89, 91, 92, 111, 121, 122, 123, 124, 125, 126, 127, 128, 129, 130, 131, 132,
    133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148,
    149, 150, 151, 152, 153, 154, 155, 156, 157, 160, 161, 162, 163, 164, 165, 166,
    167, 168, 169, 170, 171, 172, 173, 174, 175, 176, 177, 178, 179, 180, 181, 182,
    183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, 195, 196, 197, 198,
    199, 200, 201, 202, 203, 204, 205, 206, 207, 208, 209, 210, 211, 212, 213, 214,
    215, 216, 217, 218, 219, 220, 221, 222, 223, 224, 225, 226, 227, 228, 229, 230,
    231, 232, 233, 234, 235, 236, 237, 238, 239, 240, 241, 242, 243, 244, 245, 246,
    247, 248, 249, 250, 251, 252, 253, 256, 257, 258, 259, 260, 261, 262, 263, 264,
    265, 266, 267, 268, 269, 270, 271, 272, 273, 274, 275, 276, 277, 278, 279, 280,
    281, 282, 283, 284, 285, 286, 287, 288, 289, 290, 291, 292, 293, 294, 295, 296,
    297, 298, 299, 300, 301, 302, 303, 304, 305, 306, 307, 308, 309, 310, 311, 312,
    313, 314, 315, 316, 317, 318, 319, 320, 321, 322, 323, 324, 325, 326, 327, 328,
    329, 330, 331, 332, 333, 334, 335, 336, 337, 338, 339, 340, 341, 342, 343, 344,
    345, 346, 347, 348, 349, 350, 351, 352, 353, 354, 355, 356, 357, 358, 359, 360,
    361, 362, 363, 364, 365, 366, 367, 368, 369, 370, 371, 372, 373, 374, 375, 376,
    377, 378, 379, 380, 381, 382, 383, 384, 385, 386, 387, 388, 389, 390, 391, 392,
    393, 394, 395, 396, 397, 398, 399, 400, 401, 402, 403, 404, 405, 406, 407, 408,
    409, 410, 411, 412, 413, 414, 415, 416, 417, 418, 419, 420, 421, 422, 423, 424,
    425, 426, 427, 428, 429, 430, 431, 432, 433, 434, 435, 436, 437, 438, 439, 440,
    441, 442, 443, 444, 445, 446, 447, 448, 449, 450, 451, 452, 453, 454, 455, 456,
    457, 458, 459, 460, 461, 462, 463, 464, 465, 466, 467, 468, 469, 470, 471, 472,
    473, 474, 475, 476, 477, 478, 479, 480, 481, 482, 483, 484, 485, 486, 487, 488,
    489, 490, 491, 492, 493, 494, 495, 496, 497, 498, 499, 500, 501, 502, 503, 504,
    505, 506, 507, 508, 509, 510, 511, 512, 513, 514, 515, 516, 517, 518, 519, 520,
    521, 522, 523, 524, 525, 526, 527, 528, 529, 530, 531, 532, 533, 534, 535, 536,
    537, 538, 539, 540, 541, 542, 543, 544, 545, 546, 547, 548, 549, 550, 551, 552,
    553, 554, 555, 556, 557, 558, 559, 560, 561, 562, 563, 564, 565, 566, 567, 568,
    569, 570, 571, 572, 573, 574, 575, 576, 577, 578, 579, 580, 581, 582, 583, 584,
    585, 586, 587, 588, 589, 590, 591, 592, 593, 594, 595, 596, 597, 598, 599, 600,
    601, 602, 603, 604, 605, 606, 607, 608, 609, 610, 611, 612, 613, 614, 615, 616,
    617, 618, 619, 620, 621, 622, 623, 624, 625, 626, 627, 628, 629, 630, 631, 632,
    633, 634, 635, 636, 637, 638, 639, 640, 641, 642, 643, 644, 645, 646, 647, 648,
    649, 650, 651, 652, 653, 654, 655, 656, 657, 658, 659, 660, 661, 662, 663, 664,
    665, 666, 667, 668, 669, 670, 671, 672, 673, 674, 675, 676, 677, 678, 679, 680,
    681, 682, 683, 684, 685, 686, 687, 688, 689, 690, 691, 692, 693, 694, 695, 696,
    697, 698, 699, 700, 701, 702, 703, 704, 705, 706, 707, 708, 709, 710, 711, 712,
    713, 714, 715, 716, 717, 718, 719, 720, 721, 722, 723, 724, 725, 726, 727, 728,
    729, 730, 731, 732, 733, 734, 735, 736, 737, 738, 739, 740, 741, 742, 743, 744,
    745, 746, 747, 748, 749, 750, 751, 752, 753, 754, 755, 756, 757, 758, 759, 760,
    761, 762, 763, 764, 765, 766, 767, 768, 769, 770, 771, 772, 773, 774, 775, 776,
    777, 778, 779, 780, 781, 782, 783, 784, 785, 786, 787, 788, 789, 790, 791, 792,
    793, 794, 795, 796, 797, 798, 799, 800, 801, 802, 803, 804, 805, 806, 807, 808,
    809, 810, 811, 812, 813, 814, 815, 816, 817, 818, 819, 820, 821, 822, 823, 824,
    825, 826, 827,
];

#[cfg(test)]
#[path = "korean_tests.rs"]
mod tests;
