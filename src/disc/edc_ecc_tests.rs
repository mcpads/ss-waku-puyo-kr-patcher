use super::*;

/// Mode 1 섹터 기본 골격 생성 (sync + header + mode byte)
fn make_mode1_sector() -> Vec<u8> {
    let mut sector = vec![0u8; 2352];
    // Sync pattern: 00 FF*10 00
    sector[0] = 0x00;
    sector[1..12].fill(0xFF);
    sector[11] = 0x00;
    // Mode byte at offset 0x0F
    sector[0x0F] = 0x01;
    sector
}

#[test]
fn regenerate_sector_produces_valid_edc() {
    let mut sector = make_mode1_sector();
    // 유저 데이터에 값 채우기
    sector[0x10..0x18].copy_from_slice(b"TESTDATA");

    let t = tables();
    t.regenerate_sector(&mut sector).unwrap();

    // EDC 비영 확인 (데이터가 비영이므로)
    let edc = u32::from_le_bytes([
        sector[0x810],
        sector[0x811],
        sector[0x812],
        sector[0x813],
    ]);
    assert_ne!(edc, 0);

    // verify_sector_edc로 교차 검증
    assert!(t.verify_sector_edc(&sector));
}

#[test]
fn regenerate_sector_idempotent() {
    let mut sector = make_mode1_sector();
    sector[0x10..0x18].copy_from_slice(b"TESTDATA");

    let t = tables();
    t.regenerate_sector(&mut sector).unwrap();
    let snapshot = sector.clone();

    // 두 번째 regenerate
    t.regenerate_sector(&mut sector).unwrap();
    assert_eq!(sector, snapshot, "regenerate_sector should be idempotent");
}

#[test]
fn regenerate_sector_rejects_short_buffer() {
    let mut sector = vec![0u8; 100];
    let t = tables();
    assert!(t.regenerate_sector(&mut sector).is_err());
}

#[test]
fn regenerate_sector_rejects_non_mode1() {
    let mut sector = make_mode1_sector();
    sector[0x0F] = 0x02; // Mode 2
    let t = tables();
    assert!(t.regenerate_sector(&mut sector).is_err());
}

#[test]
fn verify_sector_edc_fails_for_corrupted() {
    let mut sector = make_mode1_sector();
    sector[0x10..0x18].copy_from_slice(b"TESTDATA");

    let t = tables();
    t.regenerate_sector(&mut sector).unwrap();
    assert!(t.verify_sector_edc(&sector));

    // 유저 데이터 1바이트 오염
    sector[0x10] ^= 0xFF;
    assert!(!t.verify_sector_edc(&sector), "corrupted sector should fail EDC check");
}

#[test]
fn verify_sector_edc_rejects_short() {
    let sector = vec![0u8; 100];
    let t = tables();
    assert!(!t.verify_sector_edc(&sector));
}

#[test]
fn regenerate_all_sectors_skips_non_mode1() {
    // 2섹터 버퍼: 첫 번째 Mode 1, 두 번째 Mode 2
    let mut bin = vec![0u8; 2352 * 2];

    // 첫 번째 섹터: Mode 1
    bin[0] = 0x00;
    bin[1..12].fill(0xFF);
    bin[11] = 0x00;
    bin[0x0F] = 0x01;

    // 두 번째 섹터: Mode 2
    let base = 2352;
    bin[base] = 0x00;
    bin[base + 1..base + 12].fill(0xFF);
    bin[base + 11] = 0x00;
    bin[base + 0x0F] = 0x02;

    let t = tables();
    let count = t.regenerate_all_sectors(&mut bin, 2).unwrap();
    assert_eq!(count, 1, "only Mode 1 sectors should be regenerated");
}
