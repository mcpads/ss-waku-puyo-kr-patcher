//! SPR 파일 스프라이트 텍스트 패치.
//!
//! fontdue로 한글 텍스트를 렌더링하여 SPR 파일 내 특정 영역에 4bpp로 쓰기.

use anyhow::{ensure, Result};
use fontdue::Font;

// ── 공통 헬퍼 ──────────────────────────────────────────────────

/// 텍스트를 coverage 맵으로 래스터라이즈 (중앙 정렬).
///
/// `tracking`: 글자 사이 추가 픽셀 수 (0이면 기본 간격).
/// tracking ≠ 0이면 공백 문자 폭을 1/3 축소하고 자간을 추가.
/// 수평 정렬 모드
#[derive(Clone, Copy, Debug, Default)]
pub enum HAlign {
    /// 중앙 정렬 (기본)
    #[default]
    Center,
    /// 좌측 정렬 (start_x = padding)
    Left(i32),
}

/// 수직 정렬 모드
#[derive(Clone, Copy, Debug, Default)]
pub enum VAlign {
    /// 중앙 정렬 (기본)
    #[default]
    Center,
    /// 상단 정렬 (padding px)
    Top(i32),
}

#[allow(clippy::too_many_arguments)]
fn rasterize_to_coverage(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    tracking: i32,
    reduce_space: bool,
    align: HAlign,
    valign: VAlign,
) -> Vec<u8> {
    let chars: Vec<char> = text.chars().collect();
    let mut char_renders: Vec<(fontdue::Metrics, Vec<u8>)> = Vec::new();
    let mut total_advance = 0i32;

    for (i, &ch) in chars.iter().enumerate() {
        let (metrics, bitmap) = font.rasterize(ch, font_size);
        total_advance += metrics.advance_width as i32;
        if i > 0 && ch != ' ' && chars[i - 1] != ' ' {
            total_advance += tracking;
        }
        if reduce_space && ch == ' ' {
            total_advance -= metrics.advance_width as i32 / 3;
        }
        char_renders.push((metrics, bitmap));
    }

    let start_x = match align {
        HAlign::Center => ((width as i32 - total_advance) / 2).max(0),
        HAlign::Left(pad) => pad,
    };

    // 수직 위치
    let lm = font.horizontal_line_metrics(font_size);
    let baseline_y = match valign {
        VAlign::Center => {
            if let Some(lm) = lm {
                (height as i32 + lm.ascent as i32) / 2
            } else {
                height as i32 * 3 / 4
            }
        }
        VAlign::Top(pad) => {
            if let Some(lm) = lm {
                lm.ascent as i32 + pad
            } else {
                font_size as i32 + pad
            }
        }
    };

    // coverage 캔버스에 모든 문자 렌더
    let mut coverage = vec![0u8; width * height];
    let mut cursor_x = start_x;

    for (ci, (metrics, bitmap)) in char_renders.iter().enumerate() {
        let glyph_y = baseline_y - metrics.ymin - metrics.height as i32;
        for row in 0..metrics.height {
            for col in 0..metrics.width {
                let cx = cursor_x + col as i32;
                let cy = glyph_y + row as i32;
                if cx >= 0 && (cx as usize) < width && cy >= 0 && (cy as usize) < height {
                    let src = bitmap[row * metrics.width + col];
                    let dst_idx = cy as usize * width + cx as usize;
                    coverage[dst_idx] = coverage[dst_idx].max(src);
                }
            }
        }
        let extra = {
            let ch = chars[ci];
            if reduce_space && ch == ' ' {
                -(metrics.advance_width as i32 / 2)
            } else if ci > 0 && chars[ci - 1] != ' ' {
                tracking
            } else {
                0
            }
        };
        cursor_x += metrics.advance_width as i32 + extra;
    }

    coverage
}

/// coverage 맵에서 interior(이진화) + dilated(8방향 1px 팽창) 마스크 계산.
fn compute_interior_dilated(
    coverage: &[u8],
    width: usize,
    height: usize,
    threshold: u8,
) -> (Vec<bool>, Vec<bool>) {
    let len = width * height;
    let mut interior = vec![false; len];
    for (i, &c) in coverage.iter().enumerate() {
        interior[i] = c >= threshold;
    }

    // 팽창 → 윤곽
    let mut dilated = vec![false; len];
    for y in 0..height {
        for x in 0..width {
            if interior[y * width + x] {
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let ny = y as i32 + dy;
                        let nx = x as i32 + dx;
                        if ny >= 0
                            && (ny as usize) < height
                            && nx >= 0
                            && (nx as usize) < width
                        {
                            dilated[ny as usize * width + nx as usize] = true;
                        }
                    }
                }
            }
        }
    }

    (interior, dilated)
}

/// palette 인덱스 배열을 4bpp 바이트열로 패킹.
fn pack_4bpp(palette: &[u8], width: usize, height: usize) -> Vec<u8> {
    let bpr = width / 2; // bytes per row
    let mut result = vec![0u8; bpr * height];
    for y in 0..height {
        for x in 0..width {
            let pal_idx = palette[y * width + x];
            let byte_idx = y * bpr + x / 2;
            if x % 2 == 0 {
                result[byte_idx] |= (pal_idx & 0xF) << 4;
            } else {
                result[byte_idx] |= pal_idx & 0xF;
            }
        }
    }
    result
}

// ── 공개 렌더링 함수 ──────────────────────────────────────────

/// 텍스트를 4bpp 비트맵으로 렌더링 (SPR 패치용)
///
/// - `width × height` 크기의 4bpp 비트맵 생성
/// - 배경 = `bg_pal`, 외곽선 = `outline_pal`, 채움 = `fill_pal`
/// - 텍스트 수평 중앙 정렬
#[allow(clippy::too_many_arguments)]
pub fn render_text_sprite(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    outline_pal: u8,
    fill_pal: u8,
) -> Vec<u8> {
    render_text_sprite_aligned(font, text, width, height, font_size, bg_pal, outline_pal, fill_pal, HAlign::Center, VAlign::Center)
}

/// 아웃라인 모드 4bpp 렌더링 (정렬 지정).
#[allow(clippy::too_many_arguments)]
pub fn render_text_sprite_aligned(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    outline_pal: u8,
    fill_pal: u8,
    align: HAlign,
    valign: VAlign,
) -> Vec<u8> {
    let coverage = rasterize_to_coverage(font, text, width, height, font_size, 0, false, align, valign);
    let (interior, dilated) = compute_interior_dilated(&coverage, width, height, 96);

    // palette 할당
    let mut palette = vec![bg_pal; width * height];
    for i in 0..width * height {
        if interior[i] {
            palette[i] = fill_pal;
        } else if dilated[i] {
            palette[i] = outline_pal;
        }
    }

    pack_4bpp(&palette, width, height)
}

/// 그라데이션 축 방향.
pub enum GradientAxis {
    /// 위(start)→아래(end)
    Y,
    /// 왼쪽(start)→오른쪽(end)
    X,
}

/// 텍스트를 그라데이션 4bpp 비트맵으로 렌더링.
///
/// fill/outline 팔레트를 축 방향에 따라 start→end로 보간.
#[allow(clippy::too_many_arguments)]
pub fn render_text_sprite_gradient(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    outline_start: u8,
    outline_end: u8,
    fill_start: u8,
    fill_end: u8,
    axis: GradientAxis,
) -> Vec<u8> {
    let coverage = rasterize_to_coverage(font, text, width, height, font_size, 0, false, HAlign::Center, VAlign::Center);
    let (interior, dilated) = compute_interior_dilated(&coverage, width, height, 96);

    // 그라데이션 축에 따른 콘텐트 범위
    let lerp = |a: u8, b: u8, t: f32| -> u8 {
        let v = a as f32 * (1.0 - t) + b as f32 * t;
        v.round().clamp(0.0, 15.0) as u8
    };

    let (content_start, content_end, _) = match axis {
        GradientAxis::Y => {
            let top = (0..height)
                .find(|&y| (0..width).any(|x| interior[y * width + x]))
                .unwrap_or(0);
            let bottom = (0..height)
                .rev()
                .find(|&y| (0..width).any(|x| interior[y * width + x]))
                .unwrap_or(height.saturating_sub(1));
            (top, bottom, height)
        }
        GradientAxis::X => {
            let left = (0..width)
                .find(|&x| (0..height).any(|y| interior[y * width + x]))
                .unwrap_or(0);
            let right = (0..width)
                .rev()
                .find(|&x| (0..height).any(|y| interior[y * width + x]))
                .unwrap_or(width.saturating_sub(1));
            (left, right, width)
        }
    };
    let span = (content_end - content_start).max(1) as f32;

    // palette 할당
    let mut palette = vec![bg_pal; width * height];
    for y in 0..height {
        for x in 0..width {
            let idx = y * width + x;
            let pos = match axis {
                GradientAxis::Y => y,
                GradientAxis::X => x,
            };
            let t = if pos >= content_start && pos <= content_end {
                (pos - content_start) as f32 / span
            } else if pos < content_start {
                0.0
            } else {
                1.0
            };
            let fill_val = lerp(fill_start, fill_end, t);
            let outline_val = lerp(outline_start, outline_end, t);

            if interior[idx] {
                palette[idx] = fill_val;
            } else if dilated[idx] {
                palette[idx] = outline_val;
            }
        }
    }

    pack_4bpp(&palette, width, height)
}

/// AA + 그라데이션 결합 4bpp 렌더링.
///
/// coverage 값을 palette 범위로 직접 매핑 (풀 AA) +
/// 축 방향에 따라 palette max를 `pal_max_start` → `pal_max_end`로 보간.
/// 1px 윤곽선(dilated) 추가: coverage 없는 인접 픽셀에 `outline_pal` 부여.
/// JP 원본처럼 1-15 전체를 사용하는 부드러운 그라데이션 AA + 윤곽.
#[allow(clippy::too_many_arguments)]
pub fn render_text_sprite_aa_gradient(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    pal_min: u8,
    pal_max_start: u8,
    pal_max_end: u8,
    gamma: f32,
    outline_pal: u8,
    skip_indices: &[u8],
    tracking: i32,
    axis: GradientAxis,
) -> Vec<u8> {
    let coverage = rasterize_to_coverage(font, text, width, height, font_size, tracking, tracking != 0, HAlign::Center, VAlign::Center);

    // 1px 윤곽 마스크: coverage > 0인 픽셀의 8방향 팽창
    let len = width * height;
    let mut outline_mask = vec![false; len];
    for y in 0..height {
        for x in 0..width {
            if coverage[y * width + x] > 0 {
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let ny = y as i32 + dy;
                        let nx = x as i32 + dx;
                        if ny >= 0 && (ny as usize) < height && nx >= 0 && (nx as usize) < width {
                            let ni = ny as usize * width + nx as usize;
                            if coverage[ni] == 0 {
                                outline_mask[ni] = true;
                            }
                        }
                    }
                }
            }
        }
    }

    // 콘텐트 범위 (그라데이션 축)
    let (content_start, content_end) = match axis {
        GradientAxis::Y => {
            let top = (0..height)
                .find(|&y| (0..width).any(|x| coverage[y * width + x] > 0))
                .unwrap_or(0);
            let bottom = (0..height)
                .rev()
                .find(|&y| (0..width).any(|x| coverage[y * width + x] > 0))
                .unwrap_or(height.saturating_sub(1));
            (top, bottom)
        }
        GradientAxis::X => {
            let left = (0..width)
                .find(|&x| (0..height).any(|y| coverage[y * width + x] > 0))
                .unwrap_or(0);
            let right = (0..width)
                .rev()
                .find(|&x| (0..height).any(|y| coverage[y * width + x] > 0))
                .unwrap_or(width.saturating_sub(1));
            (left, right)
        }
    };
    let span = (content_end - content_start).max(1) as f32;

    let mut palette = vec![bg_pal; width * height];
    for y in 0..height {
        for x in 0..width {
            let idx = y * width + x;
            let cov = coverage[idx];

            if cov > 0 {
                // 그라데이션 위치 (0.0 → 1.0)
                let pos = match axis {
                    GradientAxis::Y => y,
                    GradientAxis::X => x,
                };
                let t = if pos <= content_start {
                    0.0
                } else if pos >= content_end {
                    1.0
                } else {
                    (pos - content_start) as f32 / span
                };
                // 위치별 palette max 보간
                let local_max = pal_max_start as f32 * (1.0 - t) + pal_max_end as f32 * t;
                // coverage → palette 매핑 (감마 보정)
                let range = local_max - pal_min as f32;
                let a = (cov as f32 / 255.0).powf(gamma);
                let v = pal_min as f32 + a * range;
                let mut p = v.round().clamp(0.0, 15.0) as u8;
                // skip_indices에 해당하면 위로 한 칸 올림
                while skip_indices.contains(&p) && p < 15 {
                    p += 1;
                }
                palette[idx] = p;
            } else if outline_mask[idx] {
                palette[idx] = outline_pal;
            }
        }
    }

    pack_4bpp(&palette, width, height)
}

/// 텍스트를 안티앨리어싱 4bpp 비트맵으로 렌더링.
///
/// coverage 값을 palette 범위로 직접 매핑 — 부드러운 그레이스케일.
/// `pal_min`(배경쪽)~`pal_max`(채움쪽) 범위로 보간.
/// `gamma` < 1.0이면 중간값 강화 (0.5 권장), 1.0이면 선형.
#[allow(clippy::too_many_arguments)]
pub fn render_text_sprite_aa(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    pal_min: u8,
    pal_max: u8,
    gamma: f32,
) -> Vec<u8> {
    render_text_sprite_aa_tracked(
        font, text, width, height, font_size, bg_pal, pal_min, pal_max, gamma, 0,
    )
}

/// AA 렌더링 + 자간(tracking) 지원.
/// `tracking`: 글자 사이 추가 픽셀 수.
#[allow(clippy::too_many_arguments)]
pub fn render_text_sprite_aa_tracked(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    pal_min: u8,
    pal_max: u8,
    gamma: f32,
    tracking: i32,
) -> Vec<u8> {
    let coverage = rasterize_to_coverage(font, text, width, height, font_size, tracking, true, HAlign::Center, VAlign::Center);

    // coverage → palette 직접 매핑 (감마 보정 AA)
    let range = pal_max as f32 - pal_min as f32;
    let mut palette = vec![bg_pal; width * height];
    for (i, &cov) in coverage.iter().enumerate() {
        if cov > 0 {
            let t = (cov as f32 / 255.0).powf(gamma); // 감마 보정
            let v = pal_min as f32 + t * range;
            palette[i] = v.round().clamp(0.0, 15.0) as u8;
        }
    }

    pack_4bpp(&palette, width, height)
}

/// 이진 비트맵 + 1px outline 방식 4bpp 렌더링 (snes_madou 방식).
///
/// coverage ≥ 128 → fill, 1px 팽창 → outline, 나머지 → bg.
/// 글자 깨끗하고 crisp한 렌더링.
#[allow(clippy::too_many_arguments)]
/// `threshold`: coverage 이진화 기준 (128=snes_madou 기본, 64=얇은 획 보존).
pub fn render_text_sprite_crisp(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    outline_pal: u8,
    fill_pal: u8,
    tracking: i32,
    threshold: u8,
) -> Vec<u8> {
    let coverage = rasterize_to_coverage(font, text, width, height, font_size, tracking, true, HAlign::Center, VAlign::Center);
    let (interior, dilated) = compute_interior_dilated(&coverage, width, height, threshold);

    // palette 할당: fill=interior, outline=coverage AA 보간, 연한 가장자리
    let mut palette = vec![bg_pal; width * height];
    for i in 0..width * height {
        if interior[i] {
            palette[i] = fill_pal;
        } else if dilated[i] {
            // 주변 coverage에서 부드러운 outline
            let cov = coverage[i];
            if cov > 0 {
                // coverage에 따라 bg_pal ~ outline_pal 보간
                let t = cov as f32 / 255.0;
                let v = outline_pal as f32 * t;
                palette[i] = (v.round() as u8).max(1).min(outline_pal);
            } else {
                palette[i] = outline_pal;
            }
        } else if coverage[i] > 20 {
            // dilate 밖이지만 약간의 coverage → 연한 가장자리
            palette[i] = 1;
        }
    }

    pack_4bpp(&palette, width, height)
}

/// 4bpp 비트맵에 좌우 반 swap 적용 (게임 디스플레이 순서 보정).
///
/// 게임은 `[raw right_px][raw left_px]` 순서로 표시하므로,
/// 렌더링된 pixels 0..right_px → raw 끝, pixels right_px.. → raw 처음으로 재배치.
///
/// - `right_px`: 게임이 먼저 표시하는 우측 부분의 **픽셀** 폭
/// - `width`: 전체 **픽셀** 폭
pub fn apply_lr_swap(bitmap: &mut [u8], width: usize, height: usize, right_px: usize) {
    let bpr = width / 2;
    let right_bytes = right_px / 2;
    for row in 0..height {
        let s = row * bpr;
        bitmap[s..s + bpr].rotate_left(right_bytes);
    }
}

/// 텍스트를 8bpp 비트맵으로 렌더링 (256색 SPR 패치용)
///
/// 4bpp 렌더링과 동일한 아웃라인 로직을 사용하되, 출력은 1byte/pixel.
#[allow(clippy::too_many_arguments)]
pub fn render_text_sprite_8bpp(
    font: &Font,
    text: &str,
    width: usize,
    height: usize,
    font_size: f32,
    bg_pal: u8,
    outline_pal: u8,
    fill_pal: u8,
    tracking: i32,
) -> Vec<u8> {
    let coverage = rasterize_to_coverage(font, text, width, height, font_size, tracking, tracking != 0, HAlign::Center, VAlign::Center);
    let (interior, dilated) = compute_interior_dilated(&coverage, width, height, 96);

    // 8bpp: 1 byte per pixel
    let mut result = vec![bg_pal; width * height];
    for i in 0..width * height {
        if interior[i] {
            result[i] = fill_pal;
        } else if dilated[i] {
            result[i] = outline_pal;
        }
    }
    result
}

/// SPR 파일 데이터 내 특정 오프셋에 4bpp 비트맵을 쓰기
pub fn patch_spr_block(
    spr_data: &mut [u8],
    offset: usize,
    bitmap: &[u8],
) -> Result<()> {
    ensure!(
        offset + bitmap.len() <= spr_data.len(),
        "SPR 패치 범위 초과: offset=0x{:X}, len={}, buf={}",
        offset,
        bitmap.len(),
        spr_data.len()
    );
    spr_data[offset..offset + bitmap.len()].copy_from_slice(bitmap);
    Ok(())
}

#[cfg(test)]
#[path = "sprite_tests.rs"]
mod tests;
