use super::*;

#[test]
fn render_text_sprite_basic_size() {
    let font_data = include_bytes!("../../assets/fonts/MaplestoryBold.ttf");
    let font = fontdue::Font::from_bytes(
        font_data as &[u8],
        fontdue::FontSettings::default(),
    ).unwrap();

    let bitmap = render_text_sprite(&font, "테스트", 96, 16, 14.0, 0, 2, 11);
    assert_eq!(bitmap.len(), 96 * 16 / 2); // 4bpp
}

#[test]
fn patch_spr_block_basic() {
    let mut data = vec![0u8; 1024];
    let block = vec![0xFF; 100];
    patch_spr_block(&mut data, 64, &block).unwrap();
    assert_eq!(data[64], 0xFF);
    assert_eq!(data[163], 0xFF);
    assert_eq!(data[164], 0x00);
}

#[test]
fn patch_spr_block_overflow() {
    let mut data = vec![0u8; 100];
    let block = vec![0xFF; 50];
    assert!(patch_spr_block(&mut data, 60, &block).is_err());
}
