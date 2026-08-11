# ss-waku-puyo-kr-patcher

세가 새턴판 **와쿠와쿠 뿌요뿌요 던전**(T-6608G V1.001)의 한국어 패치를 빌드하는 Rust 코드입니다.

이 저장소에는 번역 대사 JSON, 원본 게임 BIN/CUE, 제3자 폰트, 빌드된 ROM과 배포용 BPS가 들어 있지 않습니다. 패치 빌드에는 아래 입력을 별도로 준비해야 합니다.

현재 개발 소스는 이미 배포된 v0.2.0 BPS보다 앞설 수 있습니다. 배포판을 적용하려면 [한글 패치 배포 저장소](https://github.com/mcpads/madou-monogatari-kr-patch#와쿠와쿠-뿌요뿌요-던전-세가-새턴)를 이용하세요.

## 필요한 입력

### 원본 게임

BIN/CUE 덤프의 두 트랙을 `roms/`에 다음 이름으로 둡니다.

```text
roms/Waku Waku Puyo Puyo Dungeon (Japan) (4M) (Track 1).bin
roms/Waku Waku Puyo Puyo Dungeon (Japan) (4M) (Track 2).bin
```

지원하는 Track 1은 다음과 같습니다.

| 항목 | 값 |
| --- | --- |
| 게임 ID | `T-6608G V1.001` |
| 크기 | `89,848,752` bytes |
| CRC32 | `B8D1E870` |
| MD5 | `567e6dfc4776c7cf3e417d5c98f34dbf` |
| SHA-1 | `e0af339ab1985b33560937fa69f01a1d19c61242` |
| SHA-256 | `3edd5058cce6c6d36b69813a8d207d15fece8b79f3b5638522325fe3fa839f69` |

### 번역 대사 자산

번역 JSON은 공개 저장소에 포함하지 않습니다. 별도로 준비한 자산을 다음 경로에 둡니다.

```text
assets/translations/scripts/
assets/translations/seq/
assets/translations/binary/
```

### 폰트

다음 폰트를 각 배포처에서 구해 `assets/fonts/`에 정확한 파일명으로 둡니다.

| 파일명 | 배포처 |
| --- | --- |
| `MaplestoryLight.ttf` | [MapleStory 서체](https://maplestory.nexon.com/Media/Font) |
| `MaplestoryBold.ttf` | [MapleStory 서체](https://maplestory.nexon.com/Media/Font) |
| `Galmuri11.ttf` | [Galmuri](https://github.com/quiple/galmuri) |
| `Galmuri9.ttf` | [Galmuri](https://github.com/quiple/galmuri) |
| `dalmoori.ttf` | [Dalmoori](https://github.com/RanolP/dalmoori-font) |

폰트의 라이선스와 사용 조건은 각 배포처를 따릅니다. 선언한 원본·번역 자산·폰트가 없을 때 관련 빌드나 테스트가 실패하는 것은 정상입니다.

## 빌드

Rust stable과 Git이 필요합니다. 의존성을 받은 뒤 테스트하고 패치된 Track 1을 만듭니다.

```bash
cargo build
cargo test --all-targets

cargo run --release -- build \
  --font assets/fonts/MaplestoryLight.ttf \
  --overflow-glyph-cache
```

기본 출력은 다음과 같습니다.

```text
out/WakuWakuPuyoDungeonKR.bin
out/WakuWakuPuyoDungeonKR_Track2.bin
out/WakuWakuPuyoDungeonKR.cue
```

Track 2는 변경하지 않고 출력 폴더로 복사하며, 생성한 CUE가 두 트랙을 참조합니다.

BPS 파일도 만들려면 패치 ROM 빌드 후 실행합니다. 생성 직후 원본에 다시 적용해 결과가 패치 ROM과 같은지 검사합니다.

```bash
cargo run --release -- bps
```

기본 출력은 `out/WakuWakuPuyoDungeonKR.bps`입니다.

## 다른 명령

```bash
cargo run -- info
cargo run -- files
cargo run -- check-overflow
cargo run -- check-glyphs
cargo run -- disasm
```

전체 옵션은 `cargo run -- --help`와 각 하위 명령의 `--help`에서 확인할 수 있습니다.

## 크레딧

- 패치 제작·리버싱·QA: mcpads
- 번역 지원: Claude Code, Codex
- 원작: Compile (1998)
