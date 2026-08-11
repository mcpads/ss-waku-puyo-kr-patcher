use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod commands;

const DEFAULT_ROM: &str = "roms/Waku Waku Puyo Puyo Dungeon (Japan) (4M) (Track 1).bin";
const DEFAULT_SSP: &str = "roms/WAKUPUYODUNGEON.ssp";

#[derive(Parser)]
#[command(name = "wakuwaku-puyo")]
#[command(about = "Sega Saturn Waku Waku Puyo Puyo Dungeon ROM hacking tool")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Display BIN/CUE disc and header information.
    Info {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
    },
    /// List ISO 9660 root directory files.
    Files {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
    },
    /// Audit GA/GR/GS SEQ layout and runtime decompressed-size records as JSON.
    AuditGaSeqSchema {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        #[arg(short, long, default_value = "out/ga_seq_schema.json")]
        output: PathBuf,
        /// FIRE_GA.SEQ 한 엔트리 +2B forward/inverse relocation PoC.
        #[arg(long)]
        growth_poc: bool,
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// 승인된 file-end SEQ appendix 정책 JSON.
        #[arg(long)]
        appendix_policy: Option<PathBuf>,
    },
    /// Extract a file from the disc image via ISO 9660.
    Extract {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// File to extract (ISO 9660 filename).
        #[arg(short, long)]
        file: String,
        /// Output path.
        #[arg(short, long, default_value = "out/extracted")]
        output: PathBuf,
    },
    /// Decompress a single CNX-compressed file from the disc (or raw file with --input).
    Decompress {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// ISO 9660 filename to decompress.
        #[arg(short, long)]
        file: Option<String>,
        /// Output path for decompressed data.
        #[arg(short, long)]
        output: PathBuf,
        /// Raw CNX file path (ROM 없이 직접 해제).
        #[arg(short, long)]
        input: Option<PathBuf>,
    },
    /// Decompress all CNX-compressed files from the disc.
    DecompressAll {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// Output directory.
        #[arg(short, long, default_value = "out/dec")]
        output: PathBuf,
    },
    /// SH-2 disassembly and binary analysis.
    Disasm {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// Disassembly mode.
        #[arg(short, long, default_value = "recursive")]
        mode: commands::disasm::DisasmMode,
        /// Start address (hex, e.g. 0x06004000). Linear mode only.
        #[arg(long)]
        start: Option<String>,
        /// End address (hex). Linear mode only.
        #[arg(long)]
        end: Option<String>,
        /// Query value (hex address, string, or memory range depending on mode).
        #[arg(short, long)]
        query: Option<String>,
        /// Output file path.
        #[arg(short, long, default_value = "out/disasm.txt")]
        output: PathBuf,
    },
    /// Decompress a standalone CNX file (not from disc).
    DecompressFile {
        /// Input CNX file.
        #[arg(short, long)]
        input: PathBuf,
        /// Output path.
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Dump font tiles from a decompressed file as PNG grid.
    FontDump {
        /// Input file (decompressed CEL/SPR).
        #[arg(short, long)]
        input: PathBuf,
        /// Output PNG path.
        #[arg(short, long, default_value = "out/font/dump.png")]
        output: PathBuf,
        /// Tile width in pixels.
        #[arg(long, default_value = "8")]
        tile_width: usize,
        /// Tile height in pixels.
        #[arg(long, default_value = "8")]
        tile_height: usize,
        /// Bits per pixel (1, 4, or 8).
        #[arg(long, default_value = "4")]
        bpp: usize,
        /// Grid columns.
        #[arg(long, default_value = "16")]
        cols: usize,
        /// Scale factor.
        #[arg(long, default_value = "4")]
        scale: usize,
        /// Vertical padding between tiles in pixels.
        #[arg(long, default_value = "3")]
        padding: usize,
        /// Horizontal padding between tiles in pixels. Defaults to --padding if omitted.
        #[arg(long)]
        padding_h: Option<usize>,
        /// Skip N tiles from start.
        #[arg(long, default_value = "0")]
        skip: usize,
        /// Number of tiles (0 = all remaining).
        #[arg(long, default_value = "0")]
        count: usize,
        /// Combine 4 tiles into 16×16 (2×2).
        #[arg(long)]
        combine_2x2: bool,
        /// Combine 2 tiles into 16×8 (1×2 horizontal).
        #[arg(long)]
        combine_1x2: bool,
        /// Combine 2 tiles into 8×16 (2×1 vertical).
        #[arg(long)]
        combine_2x1: bool,
        /// Combine NxM tiles (e.g. "4x1", "3x3").
        #[arg(long)]
        combine: Option<String>,
        /// Interleave: split tiles into top/bottom halves and pair them before combining.
        /// Use with --interleave-group to set group size (1=8x16, 2=16x16).
        #[arg(long)]
        interleave: bool,
        /// Interleave group size (default 1). 1 for 8x16, 2 for 16x16.
        #[arg(long, default_value = "1")]
        interleave_group: usize,
        /// Interleave split point (0 = auto half). For truncated last blocks.
        #[arg(long, default_value = "0")]
        interleave_half: usize,
        /// Interleave block size (0 = all at once). Set to 128 for multi-block rendering.
        #[arg(long, default_value = "0")]
        interleave_block: usize,
        /// Batch size (split into multiple files, 0 = single file).
        #[arg(long, default_value = "0")]
        batch_size: usize,
        /// Checkerboard cell background color (e.g. 48). Omit to disable.
        #[arg(long)]
        checker: Option<u8>,
        /// Show per-tile index labels.
        #[arg(long)]
        indexed: bool,
        /// Override label start index.
        #[arg(long)]
        label_start: Option<usize>,
        /// Palette indices to treat as background (e.g. --bg-index 12).
        #[arg(long, value_delimiter = ',')]
        bg_index: Vec<u8>,
    },
    /// Dump MES file text as translation-ready JSON.
    DumpScript {
        /// Input MES file (single mode).
        #[arg(short, long)]
        input: Option<PathBuf>,
        /// Process all MES files in input directory.
        #[arg(long)]
        all: bool,
        /// Input directory for --all mode.
        #[arg(long, default_value = "out/dec")]
        input_dir: PathBuf,
        /// Output JSON path (single mode).
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Output directory for --all mode.
        #[arg(long, default_value = "assets/translations/scripts/raw")]
        output_dir: PathBuf,
        /// Path to font16b_charmap.json.
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// Max entries per JSON file (0 = no split).
        #[arg(long, default_value = "32")]
        max_entries: usize,
    },
    /// Build a patched ROM with Korean translations.
    Build {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// 번역 JSON 디렉토리.
        #[arg(long, default_value = "assets/translations/scripts")]
        translations: PathBuf,
        /// font16b_charmap.json 경로.
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// 한글 TTF/OTF 폰트 경로.
        #[arg(long)]
        font: PathBuf,
        /// 출력 ROM 경로.
        #[arg(short, long, default_value = "out/WakuWakuPuyoDungeonKR.bin")]
        output: PathBuf,
        /// MES 파일 필터 (콤마 구분 glob 패턴, 예: "FIRE_COM.MES,OPEN*.MES")
        #[arg(long)]
        filter: Option<String>,
        /// 스프라이트 폰트 설정 JSON 경로 (대상별 폰트 지정).
        #[arg(long, default_value = "assets/sprite_fonts.json")]
        sprite_fonts: PathBuf,
        /// FONT16B.CEL 글리프 렌더링 사이즈 (pt).
        #[arg(long, default_value = "16.0")]
        glyph_size: f32,
        /// Route별 폰트 선택 진단 빌드 (R/S CEL + sentinel + 런타임 hook).
        #[arg(long)]
        runtime_font_poc: bool,
        /// 가상 글리프 ID를 런타임 VRAM 슬롯으로 해석하는 후보 기능.
        #[arg(long)]
        overflow_glyph_cache: bool,
        /// 첫 대사를 51개 cold 글리프로 바꾸는 C3 스트레스 진단.
        #[arg(long, requires = "overflow_glyph_cache")]
        overflow_glyph_cache_stress: bool,
        /// 선택한 GA SEQ 한 엔트리 성장 진단 빌드.
        #[arg(long)]
        seq_growth_poc: bool,
        /// 성장 진단 대상 (기본값: fire).
        #[arg(long, value_enum, requires = "seq_growth_poc")]
        seq_growth_poc_target: Option<commands::build::SeqGrowthPocTarget>,
        /// 성장 진단 대조군: 메인 바이너리 loader 크기를 원본으로 유지.
        #[arg(long, requires = "seq_growth_poc")]
        seq_growth_poc_stale_loader_size: bool,
    },
    /// 폰트 후보 비교 그리드 PNG 생성 (게임 렌더링 파이프라인 사용).
    FontCompare {
        /// 폰트 디렉토리 (하위 폴더 재귀 탐색).
        #[arg(short, long, default_value = "assets/fonts")]
        fonts_dir: PathBuf,
        /// 출력 PNG 경로.
        #[arg(short, long, default_value = "out/font_compare.png")]
        output: PathBuf,
        /// 비교할 폰트 사이즈 목록 (콤마 구분).
        #[arg(long, default_value = "12,14,16")]
        sizes: String,
        /// 셀 확대 배율.
        #[arg(long, default_value = "4")]
        scale: usize,
    },
    /// JP vs KR FONT16B.CEL 존별 비교 PNG 생성.
    ZoneCompare {
        /// ROM 파일 (원본 JP).
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// 출력 디렉토리.
        #[arg(short, long, default_value = "out/zones")]
        output: PathBuf,
    },
    /// 번역 텍스트 줄 너비 오버플로우 검사.
    CheckOverflow {
        /// MES 번역 JSON 디렉토리.
        #[arg(short, long, default_value = "assets/translations/scripts")]
        translations: PathBuf,
        /// 검사할 source 이름 (콤마 구분 glob 패턴, 예: "OPEN_*.MES").
        #[arg(long)]
        filter: Option<String>,
        /// 줄 너비 상한 (타일 수).
        #[arg(long, default_value_t = wakuwaku_puyo::text::overflow::DEFAULT_LINE_WIDTH)]
        max_width: usize,
        /// JP 원문 길이와 무관하게 지정한 줄 너비만 적용.
        #[arg(long)]
        fixed_width: bool,
        /// 위반 상세 출력.
        #[arg(short, long)]
        verbose: bool,
        /// 위반이 있으면 실패.
        #[arg(long)]
        require_clean: bool,
    },
    /// Dry-run 글리프 슬롯 분석 (ROM 불필요).
    CheckGlyphs {
        /// MES 번역 JSON 디렉토리.
        #[arg(short, long, default_value = "assets/translations/scripts")]
        translations: PathBuf,
        /// font16b_charmap.json 경로.
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// 미할당 문자 사용 예시 출력.
        #[arg(short, long)]
        verbose: bool,
    },
    /// 한글↔타일코드↔JP 역추적 (garbled text 디버깅).
    DecodeTile {
        /// font16b_charmap.json 경로.
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// 번역 JSON 디렉토리 (한글 매핑 생성용).
        #[arg(long, default_value = "assets/translations/scripts")]
        translations: PathBuf,
        /// 한글 TTF/OTF 폰트 경로.
        #[arg(long)]
        font: PathBuf,
        /// 역추적할 문자열 (garbled 한글).
        #[arg(short, long)]
        query: String,
        /// 원본 ROM (바이너리 내 타일코드 위치 검색용).
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
    },
    /// 바이너리 내 FF00-종료 타일코드 문자열을 번역 JSON으로 덤프.
    DumpBinaryStrings {
        /// font16b_charmap.json 경로.
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// 원본 ROM 경로.
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// 스캔 시작 주소 (hex).
        #[arg(long)]
        start: String,
        /// 스캔 종료 주소 (hex).
        #[arg(long)]
        end: String,
        /// 출력 JSON 경로 ("-"면 stdout).
        #[arg(short, long, default_value = "-")]
        output: PathBuf,
    },
    /// MENU.SEQ 내 FF01/FF08 종료 미추출 텍스트를 번역 JSON으로 덤프.
    DumpMenuExtras {
        /// font16b_charmap.json 경로.
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// 원본 ROM 경로.
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// 기존 번역 JSON 베이스 디렉토리 (겹침 방지용).
        #[arg(long, default_value = "assets/translations/seq")]
        existing: PathBuf,
        /// 출력 디렉토리.
        #[arg(short, long, default_value = "assets/translations/seq/raw")]
        output: PathBuf,
    },
    /// 바이너리 전수조사: 회수된 타일코드를 참조하는 모든 위치 스캔.
    ScanGarbled {
        /// font16b_charmap.json 경로.
        #[arg(long, default_value = "assets/font16b_charmap.json")]
        charmap: PathBuf,
        /// 번역 JSON 디렉토리 (한글 매핑 생성용).
        #[arg(long, default_value = "assets/translations/scripts")]
        translations: PathBuf,
        /// 원본 ROM 경로.
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
    },
    /// SPR/CEL 파일을 두 ROM에서 추출하여 비교 PNG 생성.
    SprDiff {
        /// ROM A 경로.
        #[arg(short = 'a', long, default_value = DEFAULT_ROM)]
        rom_a: PathBuf,
        /// ROM B 경로 (생략 시 ROM A와 동일).
        #[arg(short = 'b', long)]
        rom_b: Option<PathBuf>,
        /// 비교할 파일명 (ISO 9660). ROM B도 동일 파일명 사용.
        #[arg(short, long)]
        file: String,
        /// ROM B 파일명 (생략 시 --file과 동일).
        #[arg(long)]
        file_b: Option<String>,
        /// 렌더링 width 목록 (콤마 구분, 4bpp 기준 픽셀).
        #[arg(short, long, default_value = "48,128")]
        widths: String,
        /// 출력 디렉토리.
        #[arg(short, long, default_value = "out/spr_diff")]
        output: PathBuf,
        /// 픽셀 확대 배율.
        #[arg(long, default_value = "2")]
        scale: usize,
        /// 바이트 범위 (0xAAAA-0xBBBB 또는 0xAAAA+LEN).
        #[arg(long)]
        range: Option<String>,
        /// ROM A 라벨.
        #[arg(long, default_value = "A")]
        label_a: String,
        /// ROM B 라벨.
        #[arg(long, default_value = "B")]
        label_b: String,
        /// Bits per pixel (4 또는 8).
        #[arg(long, default_value = "4")]
        bpp: usize,
        /// CEL+MAP 타일맵 모드 (8bpp 8×8 타일 자동 조립).
        #[arg(long)]
        tilemap: bool,
    },
    /// SPR/CEL 파일 JP vs EN(SSP) 비교 PNG 생성.
    SprDiffSsp {
        #[arg(short, long, default_value = DEFAULT_ROM)]
        rom: PathBuf,
        /// SSP 영어 패치 아카이브 경로.
        #[arg(long, default_value = DEFAULT_SSP)]
        ssp: PathBuf,
        /// 비교할 파일명 (ISO 9660).
        #[arg(short, long)]
        file: String,
        /// 렌더링 width 목록 (콤마 구분).
        #[arg(short, long, default_value = "48,128")]
        widths: String,
        /// 출력 디렉토리.
        #[arg(short, long, default_value = "out/spr_diff")]
        output: PathBuf,
        /// 픽셀 확대 배율.
        #[arg(long, default_value = "2")]
        scale: usize,
        /// 바이트 범위 (0xAAAA-0xBBBB 또는 0xAAAA+LEN).
        #[arg(long)]
        range: Option<String>,
        /// Bits per pixel (4 또는 8).
        #[arg(long, default_value = "4")]
        bpp: usize,
        /// CEL+MAP 타일맵 모드 (8bpp 8×8 타일 자동 조립).
        #[arg(long)]
        tilemap: bool,
    },
    /// Compare two ROM images sector-by-sector or file-by-file.
    RomDiff {
        /// Path to ROM A.
        #[arg(short = 'a', long)]
        rom_a: PathBuf,
        /// Path to ROM B.
        #[arg(short = 'b', long)]
        rom_b: PathBuf,
        /// Compare a specific file in detail (CNX decompress + diff).
        #[arg(short, long)]
        file: Option<String>,
    },
    /// 원본 ROM과 패치된 ROM에서 BPS 패치 파일 생성.
    Bps {
        /// 원본 ROM (source).
        #[arg(short = 'a', long, default_value = DEFAULT_ROM)]
        source: PathBuf,
        /// 패치된 ROM (target).
        #[arg(short = 'b', long, default_value = "out/WakuWakuPuyoDungeonKR.bin")]
        target: PathBuf,
        /// 출력 BPS 파일 경로.
        #[arg(short, long, default_value = "out/WakuWakuPuyoDungeonKR.bps")]
        output: PathBuf,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Info { rom } => commands::disc::info(&rom),
        Commands::Files { rom } => commands::disc::files(&rom),
        Commands::AuditGaSeqSchema {
            rom,
            output,
            growth_poc,
            charmap,
            appendix_policy,
        } => commands::seq_schema::cmd_audit_ga_seq_schema(
            &rom,
            &output,
            growth_poc,
            &charmap,
            appendix_policy.as_deref(),
        ),
        Commands::Extract { rom, file, output } => commands::disc::extract(&rom, &file, &output),
        Commands::Decompress { rom, file, output, input } => {
            if let Some(input_path) = input {
                // Raw CNX 파일 직접 해제
                let data = std::fs::read(&input_path)
                    .map_err(|e| anyhow::anyhow!("입력 파일 읽기 실패: {}: {}", input_path.display(), e))?;
                let dec = wakuwaku_puyo::compression::decompress(&data)
                    .map_err(|e| anyhow::anyhow!("CNX 해제 실패: {:?}", e))?;
                std::fs::write(&output, &dec)
                    .map_err(|e| anyhow::anyhow!("출력 파일 쓰기 실패: {}: {}", output.display(), e))?;
                println!("Decompressed {} → {} bytes → {}", input_path.display(), dec.len(), output.display());
                Ok(())
            } else {
                let file = file.ok_or_else(|| anyhow::anyhow!("--file 또는 --input 필요"))?;
                commands::disc::decompress(&rom, &file, &output)
            }
        }
        Commands::DecompressAll { rom, output } => commands::disc::decompress_all(&rom, &output),
        Commands::Disasm {
            rom,
            mode,
            start,
            end,
            query,
            output,
        } => commands::disasm::cmd_disasm(
            &rom,
            mode,
            start.as_deref(),
            end.as_deref(),
            query.as_deref(),
            &output,
        ),
        Commands::DecompressFile { input, output } => {
            commands::disc::decompress_file(&input, &output)
        }
        Commands::FontDump {
            input,
            output,
            tile_width,
            tile_height,
            bpp,
            cols,
            scale,
            padding,
            padding_h,
            skip,
            count,
            combine_2x2,
            combine_1x2,
            combine_2x1,
            combine,
            interleave,
            interleave_group,
            interleave_half,
            interleave_block,
            batch_size,
            checker,
            indexed,
            label_start,
            bg_index,
        } => {
            let args = commands::font::FontDumpArgs {
                input,
                output,
                tile_width,
                tile_height,
                bpp,
                cols,
                scale,
                padding,
                padding_h,
                skip,
                count,
                combine_2x2,
                combine_1x2,
                combine_2x1,
                combine_wxh: combine,
                interleave,
                interleave_group,
                interleave_half,
                interleave_block,
                batch_size,
                checker,
                indexed,
                label_start,
                bg_index,
            };
            commands::font::cmd_font_dump(&args)
        }
        Commands::DumpScript {
            input,
            all,
            input_dir,
            output,
            output_dir,
            charmap,
            max_entries,
        } => commands::text::cmd_dump_script(
            input.as_deref(),
            all,
            &input_dir,
            output.as_deref(),
            &output_dir,
            &charmap,
            max_entries,
        ),
        Commands::Build {
            rom,
            translations,
            charmap,
            font,
            output,
            filter,
            sprite_fonts,
            glyph_size,
            runtime_font_poc,
            overflow_glyph_cache,
            overflow_glyph_cache_stress,
            seq_growth_poc,
            seq_growth_poc_target,
            seq_growth_poc_stale_loader_size,
        } => commands::build::cmd_build(
            &rom, &translations, &charmap, &font, &output,
            filter.as_deref(), &sprite_fonts, glyph_size, runtime_font_poc,
            overflow_glyph_cache, overflow_glyph_cache_stress, seq_growth_poc,
            seq_growth_poc_target,
            seq_growth_poc_stale_loader_size,
        ),
        Commands::FontCompare {
            fonts_dir,
            output,
            sizes,
            scale,
        } => commands::font::cmd_font_compare(&fonts_dir, &output, &sizes, scale),
        Commands::ZoneCompare {
            rom,
            output,
        } => commands::zone_compare::cmd_zone_compare(&rom, &output),
        Commands::CheckOverflow {
            translations,
            filter,
            max_width,
            fixed_width,
            verbose,
            require_clean,
        } => commands::text::cmd_check_overflow(
            &translations,
            filter.as_deref(),
            max_width,
            fixed_width,
            verbose,
            require_clean,
        ),
        Commands::CheckGlyphs {
            translations,
            charmap,
            verbose,
        } => commands::glyphs::cmd_check_glyphs(&translations, &charmap, verbose),
        Commands::DecodeTile {
            charmap,
            translations,
            query,
            rom,
            ..
        } => commands::decode_tile::cmd_decode_tile(&charmap, &translations, &query, &rom),
        Commands::DumpBinaryStrings {
            charmap,
            rom,
            start,
            end,
            output,
        } => commands::garbled::cmd_dump_binary_strings(&charmap, &rom, &start, &end, &output),
        Commands::DumpMenuExtras {
            charmap,
            rom,
            existing,
            output,
        } => commands::garbled::cmd_dump_menu_extras(&charmap, &rom, &existing, &output),
        Commands::ScanGarbled {
            charmap,
            translations,
            rom,
        } => commands::garbled::cmd_scan_garbled(&charmap, &translations, &rom),
        Commands::SprDiff {
            rom_a,
            rom_b,
            file,
            file_b,
            widths,
            output,
            scale,
            range,
            label_a,
            label_b,
            bpp,
            tilemap,
        } => {
            let ws: Vec<usize> = widths
                .split(',')
                .filter_map(|s| s.trim().parse().ok())
                .collect();
            let actual_rom_b = rom_b.as_deref().unwrap_or(&rom_a);
            let actual_file_b = file_b.as_deref().unwrap_or(&file);
            commands::spr_diff::cmd_spr_diff(
                &rom_a, actual_rom_b, &file, actual_file_b, &ws, &output, scale,
                range.as_deref(), &label_a, &label_b, bpp, tilemap,
            )
        }
        Commands::SprDiffSsp {
            rom,
            ssp,
            file,
            widths,
            output,
            scale,
            range,
            bpp,
            tilemap,
        } => {
            let ws: Vec<usize> = widths
                .split(',')
                .filter_map(|s| s.trim().parse().ok())
                .collect();
            commands::spr_diff::cmd_spr_diff_ssp(
                &rom, &ssp, &file, &ws, &output, scale,
                range.as_deref(), bpp, tilemap,
            )
        }
        Commands::RomDiff { rom_a, rom_b, file } => {
            commands::diff::cmd_rom_diff(&rom_a, &rom_b, file.as_deref())
        }
        Commands::Bps { source, target, output } => {
            let source_data = std::fs::read(&source)
                .map_err(|e| anyhow::anyhow!("원본 ROM 읽기 실패: {}: {}", source.display(), e))?;
            let target_data = std::fs::read(&target)
                .map_err(|e| anyhow::anyhow!("패치 ROM 읽기 실패: {}: {}", target.display(), e))?;
            let patch = wakuwaku_puyo::disc::bps::generate_bps(&source_data, &target_data);
            std::fs::write(&output, &patch)
                .map_err(|e| anyhow::anyhow!("BPS 파일 쓰기 실패: {}: {}", output.display(), e))?;
            let source_crc = crc32fast::hash(&source_data);
            let target_crc = crc32fast::hash(&target_data);
            eprintln!("BPS 패치 생성: {} bytes → {}", patch.len(), output.display());
            eprintln!("  Source CRC32: {:08X} ({})", source_crc, source.display());
            eprintln!("  Target CRC32: {:08X} ({})", target_crc, target.display());
            // 라운드트립 검증
            let verified = wakuwaku_puyo::disc::bps::apply_bps(&source_data, &patch)?;
            anyhow::ensure!(verified == target_data, "BPS 라운드트립 검증 실패");
            eprintln!("  라운드트립 검증: OK");
            Ok(())
        }
    }
}
