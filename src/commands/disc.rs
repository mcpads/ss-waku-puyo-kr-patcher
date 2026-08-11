use std::path::Path;

use anyhow::Result;

use wakuwaku_puyo::compression;
use wakuwaku_puyo::disc::{DiscImage, Iso9660, SaturnHeader};
use wakuwaku_puyo::disc::sector::{RAW_SECTOR_SIZE, bcd_to_dec};

pub fn info(rom_path: &Path) -> Result<()> {
    let disc = DiscImage::from_bin_file(rom_path)?;
    let sector0 = disc.read_user_data(0)?;
    let header = SaturnHeader::parse(sector0)?;

    println!("{}", header);
    println!();
    println!("Disc sectors:   {}", disc.sector_count());
    println!("Disc size:      {} bytes", disc.sector_count() * RAW_SECTOR_SIZE);

    let sector = disc.read_sector(0)?;
    println!(
        "Sector 0 MSF:   {:02}:{:02}:{:02}",
        bcd_to_dec(sector.minutes),
        bcd_to_dec(sector.seconds),
        bcd_to_dec(sector.frames)
    );

    let iso = Iso9660::parse(&disc)?;
    println!();
    println!("Volume ID:      {}", iso.pvd.volume_id);
    println!("Volume size:    {} sectors", iso.pvd.volume_space_size);
    println!("Block size:     {} bytes", iso.pvd.logical_block_size);

    Ok(())
}

pub fn files(rom_path: &Path) -> Result<()> {
    let disc = DiscImage::from_bin_file(rom_path)?;
    let iso = Iso9660::parse(&disc)?;
    let entries = iso.list_root(&disc)?;

    println!("{:<30} {:>10}  {:>8}  Type", "Name", "Size", "LBA");
    println!("{}", "-".repeat(60));

    for entry in &entries {
        if entry.name == "." || entry.name == ".." {
            continue;
        }
        let file_type = if entry.is_directory {
            "DIR"
        } else {
            let data = disc.extract_file(entry.lba, entry.size.min(16))?;
            if compression::is_cnx(&data) {
                "CNX"
            } else {
                "RAW"
            }
        };
        println!(
            "{:<30} {:>10}  {:>#08X}  {}",
            entry.name, entry.size, entry.lba, file_type
        );
    }

    let file_count = entries.iter().filter(|e| !e.is_directory && e.name != "." && e.name != "..").count();
    let dir_count = entries.iter().filter(|e| e.is_directory && e.name != "." && e.name != "..").count();
    println!();
    println!("{} files, {} directories", file_count, dir_count);

    Ok(())
}

pub fn extract(rom_path: &Path, file_name: &str, output_path: &Path) -> Result<()> {
    let disc = DiscImage::from_bin_file(rom_path)?;
    let iso = Iso9660::parse(&disc)?;

    let entry = iso
        .find_file(&disc, file_name)?
        .ok_or_else(|| anyhow::anyhow!("File not found: {}", file_name))?;

    let data = iso.extract_file(&disc, &entry)?;

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_path, &data)?;

    println!(
        "Extracted {} ({} bytes, LBA {:#X}) → {}",
        file_name,
        data.len(),
        entry.lba,
        output_path.display()
    );

    Ok(())
}

pub fn decompress(rom_path: &Path, file_name: &str, output_path: &Path) -> Result<()> {
    let disc = DiscImage::from_bin_file(rom_path)?;
    let iso = Iso9660::parse(&disc)?;

    let entry = iso
        .find_file(&disc, file_name)?
        .ok_or_else(|| anyhow::anyhow!("File not found: {}", file_name))?;

    let data = iso.extract_file(&disc, &entry)?;

    if !compression::is_cnx(&data) {
        anyhow::bail!("{} is not CNX-compressed", file_name);
    }

    let header = compression::parse_header(&data)?;
    let decompressed = compression::decompress(&data)?;

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output_path, &decompressed)?;

    println!(
        "Decompressed {} ({} → {} bytes, subtype: {}) → {}",
        file_name,
        header.compressed_size,
        decompressed.len(),
        String::from_utf8_lossy(&header.subtype),
        output_path.display()
    );

    Ok(())
}

pub fn decompress_all(rom_path: &Path, output_dir: &Path) -> Result<()> {
    let disc = DiscImage::from_bin_file(rom_path)?;
    let iso = Iso9660::parse(&disc)?;
    let entries = iso.list_root(&disc)?;

    std::fs::create_dir_all(output_dir)?;

    let mut cnx_count = 0;
    let mut raw_count = 0;

    for entry in &entries {
        if entry.is_directory || entry.name == "." || entry.name == ".." {
            continue;
        }

        let data = iso.extract_file(&disc, entry)?;

        if compression::is_cnx(&data) {
            match compression::decompress(&data) {
                Ok(decompressed) => {
                    let out_path = output_dir.join(&entry.name);
                    std::fs::write(&out_path, &decompressed)?;
                    cnx_count += 1;
                    println!("  {} ({} → {} bytes)", entry.name, data.len(), decompressed.len());
                }
                Err(e) => {
                    eprintln!("  {} FAILED: {}", entry.name, e);
                }
            }
        } else {
            raw_count += 1;
        }
    }

    println!();
    println!("Decompressed {} CNX files, skipped {} non-CNX files", cnx_count, raw_count);

    Ok(())
}

pub fn decompress_file(input: &Path, output: &Path) -> Result<()> {
    let data = std::fs::read(input)?;
    let header = compression::parse_header(&data)?;
    let decompressed = compression::decompress(&data)?;

    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(output, &decompressed)?;

    println!(
        "Decompressed {} ({} → {} bytes, subtype: {}) → {}",
        input.display(),
        header.compressed_size,
        decompressed.len(),
        String::from_utf8_lossy(&header.subtype),
        output.display()
    );
    Ok(())
}
