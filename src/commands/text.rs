use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use wakuwaku_puyo::text;

pub(crate) fn cmd_dump_script(
    input: Option<&Path>,
    all: bool,
    input_dir: &Path,
    output: Option<&Path>,
    output_dir: &Path,
    charmap: &Path,
    max_entries: usize,
) -> Result<()> {
    let json_data = fs::read_to_string(charmap)
        .context(format!("charmap 파일 읽기 실패: {}", charmap.display()))?;
    let table = text::GlyphTable::from_charmap_json(&json_data).context("charmap 파싱 실패")?;
    println!(
        "Loaded {} glyphs from {}",
        table.glyph_count(),
        charmap.display()
    );

    if all {
        fs::create_dir_all(output_dir).context("출력 디렉토리 생성 실패")?;

        let mut dir_entries: Vec<_> = fs::read_dir(input_dir)
            .context("입력 디렉토리 읽기 실패")?
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.path()
                    .extension()
                    .map(|ext| ext.eq_ignore_ascii_case("mes"))
                    .unwrap_or(false)
            })
            .collect();
        dir_entries.sort_by_key(|e| e.file_name());

        let mut file_count = 0;
        let mut total_entries = 0;

        for entry in dir_entries {
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy().to_string();
            let data =
                fs::read(&path).context(format!("파일 읽기 실패: {}", path.display()))?;

            let dump = text::parse_mes(&data, &file_name, &table);
            let stem = path.file_stem().unwrap().to_string_lossy().to_string();
            let files = write_script_dump(&dump, output_dir, &stem, max_entries)?;

            let filtered_msg = if dump.filtered.is_empty() {
                String::new()
            } else {
                format!(", {} filtered", dump.filtered.len())
            };
            println!(
                "  {} → {} ({} entries{}, {} file{})",
                file_name,
                files[0].display(),
                dump.entries.len(),
                filtered_msg,
                files.len(),
                if files.len() > 1 { "s" } else { "" },
            );
            total_entries += dump.entries.len();
            file_count += 1;
        }

        println!(
            "\nProcessed {} MES files ({} entries) to {}",
            file_count,
            total_entries,
            output_dir.display()
        );
    } else {
        let input_path = input.context("--input is required (or use --all)")?;
        let data =
            fs::read(input_path).context(format!("파일 읽기 실패: {}", input_path.display()))?;
        let file_name = input_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown".into());

        let dump = text::parse_mes(&data, &file_name, &table);

        if let Some(out_path) = output {
            let parent = out_path.parent().unwrap_or(Path::new("."));
            fs::create_dir_all(parent).context("출력 디렉토리 생성 실패")?;
            let stem = out_path
                .file_stem()
                .unwrap()
                .to_string_lossy()
                .to_string();
            let files = write_script_dump(&dump, parent, &stem, max_entries)?;
            println!(
                "Dumped {} entries from {} → {} file(s)",
                dump.entries.len(),
                file_name,
                files.len()
            );
            for f in &files {
                println!("  {}", f.display());
            }
        } else {
            let json = serde_json::to_string_pretty(&dump).context("JSON 직렬화 실패")?;
            println!("{}", json);
        }
    }

    Ok(())
}

/// ScriptDump를 1개 이상의 JSON 파일로 출력. max_entries 초과 시 분할.
fn write_script_dump(
    dump: &text::ScriptDump,
    dir: &Path,
    stem: &str,
    max_entries: usize,
) -> Result<Vec<PathBuf>> {
    if max_entries == 0 || dump.entries.len() <= max_entries {
        let path = dir.join(format!("{}.json", stem));
        let json = serde_json::to_string_pretty(dump).context("JSON 직렬화 실패")?;
        fs::write(&path, &json).context(format!("파일 쓰기 실패: {}", path.display()))?;
        return Ok(vec![path]);
    }

    let chunks: Vec<_> = dump.entries.chunks(max_entries).collect();
    let mut paths = Vec::new();

    for (i, chunk) in chunks.iter().enumerate() {
        let part = text::ScriptDump {
            source: dump.source.clone(),
            source_md5: dump.source_md5.clone(),
            entries: chunk.to_vec(),
            filtered: if i == 0 {
                dump.filtered.clone()
            } else {
                Vec::new()
            },
        };
        let path = dir.join(format!("{}_{:02}.json", stem, i + 1));
        let json = serde_json::to_string_pretty(&part).context("JSON 직렬화 실패")?;
        fs::write(&path, &json).context(format!("파일 쓰기 실패: {}", path.display()))?;
        paths.push(path);
    }

    Ok(paths)
}

// ---------------------------------------------------------------------------
// check-overflow: 줄 너비 오버플로우 검사
// ---------------------------------------------------------------------------

pub(crate) fn cmd_check_overflow(
    translations_dir: &Path,
    filter: Option<&str>,
    max_width: usize,
    fixed_width: bool,
    verbose: bool,
    require_clean: bool,
) -> Result<()> {
    use wakuwaku_puyo::text::overflow::{self, ViolationKind};
    use wakuwaku_puyo::text::script::ScriptDump;

    println!("=== 줄 너비 오버플로우 검사 (max_width={}) ===\n", max_width);

    // MES + SEQ + BIN 디렉토리 스캔
    let scan_dirs = ["needs_review", "needs_human_review", "complete"];
    let base_dir = translations_dir.parent().unwrap_or(translations_dir);
    let seq_dir = base_dir.join("seq");
    let bin_dir = base_dir.join("binary");

    let mut all_dirs: Vec<PathBuf> = Vec::new();
    for d in &scan_dirs {
        let p = translations_dir.join(d);
        if p.is_dir() {
            all_dirs.push(p);
        }
        if seq_dir.is_dir() {
            let sp = seq_dir.join(d);
            if sp.is_dir() {
                all_dirs.push(sp);
            }
        }
        if bin_dir.is_dir() {
            let bp = bin_dir.join(d);
            if bp.is_dir() {
                all_dirs.push(bp);
            }
        }
    }

    let mut all_dumps: Vec<ScriptDump> = Vec::new();
    for dir in &all_dirs {
        let mut json_files: Vec<PathBuf> = fs::read_dir(dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .collect();
        json_files.sort();

        for json_path in json_files {
            let content = fs::read_to_string(&json_path)
                .with_context(|| format!("{} 읽기 실패", json_path.display()))?;
            let dump: ScriptDump = serde_json::from_str(&content)
                .with_context(|| format!("{} 파싱 실패", json_path.display()))?;
            all_dumps.push(dump);
        }
    }

    if let Some(pattern) = filter {
        let sources: Vec<&str> = all_dumps.iter().map(|dump| dump.source.as_str()).collect();
        let matched: std::collections::HashSet<String> =
            text::filter_mes_names(&sources, pattern).into_iter().collect();
        all_dumps.retain(|dump| matched.contains(&dump.source));
    }

    let file_count = all_dumps.len();
    ensure!(
        file_count > 0,
        "검사할 번역 JSON이 없음{}",
        filter.map_or_else(String::new, |pattern| format!(": --filter {pattern}"))
    );

    println!("스캔: {} JSON 파일\n", file_count);

    // 위반 검사
    let mut all_violations = Vec::new();
    for dump in &all_dumps {
        let violations = if fixed_width {
            overflow::check_script_at_fixed_width(dump, max_width)
        } else {
            overflow::check_script(dump, max_width)
        };
        all_violations.extend(violations);
    }

    // 소스별 집계
    let mut by_source: std::collections::BTreeMap<String, Vec<&overflow::Violation>> =
        std::collections::BTreeMap::new();
    for v in &all_violations {
        by_source.entry(v.source.clone()).or_default().push(v);
    }

    println!("--- 위반 요약: {} 소스, {} 위반 ---", by_source.len(), all_violations.len());
    for (source, violations) in &by_source {
        let max_over: usize = violations
            .iter()
            .map(|v| match &v.kind {
                ViolationKind::LineOverflow {
                    tile_count, limit, ..
                } => tile_count - limit,
            })
            .max()
            .unwrap_or(0);
        println!("  {} : {}건 (최대 +{}타일)", source, violations.len(), max_over);
    }

    // 상세: 엔트리 단위로 전체 줄 구조 표시
    if verbose {
        // 위반이 있는 엔트리 ID 수집
        let violation_ids: std::collections::HashSet<(&str, &str)> = all_violations
            .iter()
            .map(|v| (v.source.as_str(), v.entry_id.as_str()))
            .collect();

        println!("\n--- 위반 엔트리 상세 ({} 엔트리) ---", {
            let unique: std::collections::HashSet<_> = all_violations
                .iter()
                .map(|v| (&v.source, &v.entry_id))
                .collect();
            unique.len()
        });

        for dump in &all_dumps {
            for entry in &dump.entries {
                let ko = match &entry.ko {
                    Some(k) if !k.is_empty() => k,
                    _ => continue,
                };
                if !violation_ids.contains(&(dump.source.as_str(), entry.id.as_str())) {
                    continue;
                }

                let width = overflow::effective_width_for_source(&dump.source, max_width);
                let lines = overflow::measure_lines(ko);
                let has_overflow = lines.iter().any(|l| l.tile_count > width);
                if !has_overflow {
                    continue;
                }

                println!("\n  [{} #{}]", dump.source, entry.id);
                for (i, line) in lines.iter().enumerate() {
                    let marker = if line.tile_count > width {
                        let over = line.tile_count - width;
                        format!(" ← +{}", over)
                    } else {
                        String::new()
                    };
                    println!("    {:2}: [{:2}] {}{}", i, line.tile_count, line.display_text, marker);
                }
            }
        }
    }

    // 통계
    let dump_refs: Vec<&ScriptDump> = all_dumps.iter().collect();
    let stats = if fixed_width {
        overflow::compute_stats_at_fixed_width(&dump_refs, max_width)
    } else {
        overflow::compute_stats(&dump_refs, max_width)
    };

    println!("\n--- 통계 ---");
    println!("  총 엔트리: {}, 총 줄: {}", stats.total_entries, stats.total_lines);
    println!(
        "  초과 줄: {} ({:.1}%), 초과 엔트리: {}",
        stats.overflow_lines,
        if stats.total_lines > 0 {
            stats.overflow_lines as f64 / stats.total_lines as f64 * 100.0
        } else {
            0.0
        },
        stats.overflow_entries
    );
    println!("  최대 타일 수: {}", stats.max_tile_count);

    // 분포 (max_width 근처)
    if verbose {
        println!("\n--- 타일 수 분포 ({}+ 근처) ---", max_width.saturating_sub(3));
        for &(tiles, count) in &stats.tile_distribution {
            if tiles >= max_width.saturating_sub(3) {
                let marker = if tiles > max_width { " <<<" } else { "" };
                println!("  {:2}타일: {:4}줄{}", tiles, count, marker);
            }
        }
    }

    if require_clean {
        ensure!(
            all_violations.is_empty(),
            "줄 너비 위반 {}건",
            all_violations.len()
        );
    }

    Ok(())
}
