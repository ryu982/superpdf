# SuperPDF

Windows에서 빠르고 가볍게 PDF를 보고 편집하는 **로컬 전용 PDF 편집기 · 퀵 뷰어**입니다.
이미지·한글(HWP/HWPX)·Word(DOCX) 파일을 끌어다 놓거나 `Ctrl+V`로 붙여넣으면 즉시 PDF 페이지로 변환·병합되며, 모든 문서는 외부 서버로 전송되지 않고 내 PC 안에서만 처리됩니다.

## 다운로드

[SuperPDF v0.3.0 · Windows x64](https://github.com/ryu982/superpdf/releases/tag/v0.3.0)

| 용도 | 다운로드 | 사용 방법 |
| --- | --- | --- |
| 설치형 (EXE) | [SuperPDF_0.3.0_x64-setup.exe](https://github.com/ryu982/superpdf/releases/download/v0.3.0/SuperPDF_0.3.0_x64-setup.exe) | 시작 메뉴·바탕화면 바로가기와 PDF·이미지 파일 연결을 함께 설치합니다. |
| 설치형 (MSI) | [SuperPDF_0.3.0_x64_ko-KR.msi](https://github.com/ryu982/superpdf/releases/download/v0.3.0/SuperPDF_0.3.0_x64_ko-KR.msi) | Windows 표준 설치 관리자(MSI) 패키지입니다. |
| 무설치형 | [SuperPDF.exe](https://github.com/ryu982/superpdf/releases/download/v0.3.0/SuperPDF.exe) | PDFium 엔진이 내장된 단일 실행 파일입니다. 원하는 폴더에 두고 바로 실행합니다. |

## 주요 기능

- **드래그앤드롭 · `Ctrl+V` 즉시 변환 및 병합**
  - PDF, 이미지(`PNG/JPG/WEBP/BMP/GIF/TIFF`), 한글(`HWP/HWPX`), Word(`DOCX`)를 왼쪽 페이지 영역에 끌어놓거나 탐색기에서 복사 후 `Ctrl+V`하면 바로 페이지가 추가됩니다.
  - 이미지는 비율을 유지한 채 **A4 상하좌우 2.5cm 여백** 안에 자동 맞춤됩니다(설정에서 여백 조절 가능).
  - PC에 한컴오피스·MS Word가 설치되어 있으면 COM 원본 벡터 변환을 사용하고, 미설치 환경에서도 내장 Rust 변환 엔진으로 즉시 변환합니다.
- **퀵 뷰어 · 다중 탭 · 기본 뷰어 지원**
  - 왼쪽 탐색 창에서 **페이지 · 북마크(목차) · 주석 · 개인정보 · 본문 검색**을 빠르게 전환합니다.
  - 한 화면에 **1페이지 / 2페이지 / 3페이지** 나란히 보기, 연속 스크롤, 썸네일 그리드를 지원합니다.
  - Windows에서 PDF 및 그림파일 기본 뷰어로 설정할 수 있으며, 그림파일을 열었을 때 **좌우 화살표(`←`/`→`)**로 같은 폴더의 이전·다음 이미지를 바로 넘겨봅니다.
- **페이지 편집 & 증거번호 · 도장 날인**
  - 썸네일 드래그 순서 변경, 페이지 경계 `✂` 클릭 분할, 범위 분할(`1-3, 5`), 회전·복제·삭제·역순 정렬과 무제한 실행 취소(`Ctrl+Z` / `Ctrl+Y`).
  - **증거번호 마킹**: 페이지 어느 곳을 클릭해도 우측 중앙(여백 0.5cm) 고정 위치에 세로 한글 + 정방향 숫자로 깔끔하게 벡터 합성되며 일괄 자동 채번·가지번호·복수 추가를 지원합니다.
  - **도장 등록 및 날인**: 스캔·촬영한 도장 이미지의 **흰 배경을 자동으로 투명화**하여 영구 보관하거나, 원형 직인·사각 직인·타원 막도장·가로 고무인을 바로 제작해 실시간 미리보기로 원하는 위치에 날인합니다.
- **개인정보 탐색 및 영구 가림**
  - 성명·주민등록번호·연락처·이메일·계좌번호·사업자번호를 100% 로컬에서 자동 탐색합니다.
  - 드래그 모자이크와 **300DPI 픽셀 치환 영구 가림(True Redaction)** 및 PDF 메타데이터 자동 삭제를 지원합니다.
- **GitHub 무음 자동 업데이트 (잠수함 패치)**
  - 프로그램 실행 시 GitHub Releases 최신 버전을 백그라운드로 확인하고, 새 버전이 있으면 작업 방해 없이 미리 다운로드·무결성 검증(PE/MSI 헤더)까지 끝내둡니다.
  - 프로그램을 닫을 때 알림·설치 창 없이 조용히 최신 버전으로 자동 교체되며(포터블 자체 교체 / NSIS `/S` 무음 업그레이드), 필요 시 상단 `✨ 준비됨` 버튼으로 즉시 재시작 적용도 가능합니다. (`설정 → 업데이트 · 버전`에서 켜기/끄기 가능)

## 기본 단축키 (`Ctrl + ,` 설정에서 변경 가능)

| 기능 | 단축키 |
| --- | --- |
| 파일 열기 (새 탭) | `Ctrl + O` |
| PDF 저장 | `Ctrl + S` |
| 현재 탭 닫기 / 종료 | `Ctrl + W` / `Ctrl + Q` |
| 환경 설정 (아이콘·글자 크기 · 단축키 · 기본 뷰어) | `Ctrl + ,` |
| 본문 검색 / 왼쪽 탐색 창 토글 | `Ctrl + F` / `Ctrl + B` |
| 증거번호 찍기 / 도장 날인 | `E` / `D` |
| 1페이지 / 2페이지 / 3페이지 보기 | `Alt + 1` / `Alt + 2` / `Alt + 3` |
| 페이지 회전 / 삭제 | `R` / `Delete` |

## 기술 스택 및 직접 빌드

- **코어 엔진**: Rust (`superpdf-core`) + PDFium + `lopdf` / `pdf-writer`
- **데스크톱 UI**: Tauri v2 + Svelte 5 + Tailwind CSS

```powershell
# 1. PDFium 런타임 다운로드 (최초 1회)
.\scripts\setup_pdfium.ps1

# 2. 프론트엔드 의존성 설치
cd apps\desktop
npm install

# 3. 개발 모드 실행
npm run tauri dev

# 4. 릴리스 빌드 (SuperPDF.exe + NSIS/MSI 설치 패키지)
npm run tauri build
```

## 라이선스

[MIT License](./LICENSE)
