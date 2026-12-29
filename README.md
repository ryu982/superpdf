![SuperPDF · Windows용 PDF 편집기와 퀵 뷰어](docs/superpdf.svg)

<p align="center">
  <strong>한글 문서와 사진을 하나의 PDF로 합치고, 증거번호와 도장까지 한 번에 찍으세요.</strong><br>
  문서 변환과 편집은 내 PC에서 처리합니다.
</p>

<p align="center">
  <a href="https://github.com/ryu982/superpdf/releases/download/v0.4.4/SuperPDF_0.4.4_x64-setup.exe"><strong>Windows x64 설치하기 ↓</strong></a>
  &nbsp; · &nbsp;
  <a href="https://github.com/ryu982/superpdf/releases/download/v0.4.4/SuperPDF.exe">무설치 버전 ↓</a>
  &nbsp; · &nbsp;
  <a href="https://github.com/ryu982/superpdf/releases/download/v0.4.4/SuperPDF_0.4.4_x64_ko-KR.msi">MSI ↓</a>
  &nbsp; · &nbsp;
  <a href="https://github.com/ryu982/superpdf/releases/tag/v0.4.4">v0.4.4 변경 내역</a>
</p>

## Windows에서 설치나 실행이 차단될 때

먼저 [SuperPDF 공식 릴리스](https://github.com/ryu982/superpdf/releases)에서 받은 파일인지 확인하세요. 설치 파일은 `SuperPDF_버전_x64-setup.exe`, 무설치 파일은 `SuperPDF.exe`입니다.

> [!WARNING]
> **“Windows의 PC 보호”가 표시될 때**: SmartScreen 경고창에서 **추가 정보**를 눌러 앱 이름과 게시자를 확인하세요. 파일의 출처를 신뢰할 수 있고 악성코드 탐지 경고가 없다면 **실행**을 선택하세요.

> [!CAUTION]
> **Microsoft Defender가 위협을 감지하거나 파일을 격리했을 때**: 실행을 중단하고 **Windows 보안 → 바이러스 및 위협 방지 → 보호 기록**에서 탐지 이름을 확인하세요. 파일을 복원하거나 예외로 등록하지 말고 SuperPDF 버전과 탐지 이름을 [이슈](https://github.com/ryu982/superpdf/issues)에 알려 주세요.
>
> **실행 버튼이 없거나 조직에서 차단했을 때**: 보안 기능을 끄지 마세요. 회사나 학교 PC라면 관리자에게 공식 릴리스 링크와 경고 문구를 보내 설치 승인을 요청하세요.

## 첫 PDF 만들기

1. **파일 모으기**　탭 옆의 `＋`로 새 페이지를 열고, 탐색기에서 복사한 파일이나 캡처한 이미지를 `Ctrl+V`로 붙여넣습니다. 끌어다 놓거나 **파일 열기**로 골라도 됩니다.
2. **순서 정리하기**　썸네일을 끌어 순서를 바꿉니다. 문서를 나누려면 페이지 사이의 ✂를 누릅니다.
3. **표시하고 저장하기**　`E`로 증거번호를 넣거나 `D`로 도장을 찍은 뒤 `Ctrl+S`로 저장합니다.

> **지원 형식**　PDF · 한글(HWP, HWPX) · Word(DOCX) · 이미지(PNG, JPG, WEBP, BMP, GIF, TIFF)

## 주요 기능

| 작업&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp;&nbsp; | 사용 방법 |
| --- | --- |
| **문서 비교** | 여러 탭을 열거나 한 화면에 최대 3쪽을 나란히 봅니다. 탭은 끌어서 순서를 바꿀 수 있습니다. **보기** 탭에서 연속해서 넘기기(기본)와 화면 단위로 넘기기 중에 고릅니다. 왼쪽 창에서 목차, 주석, 본문 검색 결과를 오갈 수 있습니다. |
| **페이지 편집** | `Ctrl`/`Shift` 클릭으로 여러 페이지나 연속 범위를 선택하고, 우클릭 팝업 메뉴에서 지정 위치 이동·한 칸/맨 앞/맨 뒤 이동·회전·복제·일괄 삭제를 실행할 수 있습니다. `1-3, 5` 범위 분할도 지원합니다. |
| **증거번호** | 페이지 오른쪽 중앙에 세로로 표시하며 찍은 뒤 자동으로 손 도구로 전환됩니다. 본문 증거번호나 왼쪽 썸네일 하단 배지를 클릭해 미니팝업에서 `노/사/증`·번호를 바로 수정하고 중복 번호를 경고받을 수 있습니다. |
| **도장 날인** | 도장 사진의 흰 배경을 투명하게 처리합니다. 원형·사각 직인, 타원형 막도장, 가로 고무인도 직접 만들 수 있습니다. |
| **개인정보 가림** | 이름, 주민등록번호, 연락처, 이메일, 계좌번호, 사업자번호를 탐색합니다. 영구 가림은 해당 영역의 픽셀을 교체하며 PDF 메타데이터도 삭제할 수 있습니다. |
| **이미지 탐색** | Windows 기본 뷰어로 지정할 수 있습니다. 이미지 탭에서 `←`·`→`로 같은 폴더의 사진을 넘기고, 오른쪽 전문 정보 패널(EXIF·GPS·DPI·히스토그램) 확인 및 `Delete`로 휴지통 삭제를 지원합니다. |

<details>
<summary><strong>한글·Word 변환과 이미지 여백</strong></summary>

한컴오피스나 Microsoft Word가 설치되어 있으면 해당 프로그램을 이용해 변환합니다. 내장 변환기를 사용할 때는 원본과 서식이 달라질 수 있습니다.

이미지는 비율을 유지하면서 A4 용지에 맞춥니다. 기본 여백은 상하좌우 2.5cm이며 설정에서 조절할 수 있습니다.

</details>

<details>
<summary><strong>설치 방식과 자동 업데이트</strong></summary>

- **EXE**로 설치하면 바로가기와 파일 연결을 설정할 수 있습니다.
- **무설치 버전**은 PDFium을 포함한 단일 실행 파일입니다. 원하는 폴더에서 바로 실행하세요.
- **MSI**는 Windows Installer용 패키지입니다.

자동 업데이트를 켜면 시작할 때 GitHub Releases에서 새 버전을 확인하고 내려받습니다. 종료할 때 적용하거나 상단의 **준비됨** 버튼으로 바로 재시작할 수 있습니다. 자동 업데이트는 **설정 → 업데이트 · 버전**에서 변경합니다.

</details>

## 자주 쓰는 단축키

| 기능 | 단축키 |
| --- | --- |
| 파일 열기 (새 탭) | `Ctrl + O` |
| PDF 저장 / 다른 이름으로 저장 / 인쇄 | `Ctrl + S` / `Ctrl + Shift + S` / `Ctrl + P` |
| 현재 탭 닫기 | `Ctrl + W`로 마지막 탭을 닫은 뒤 한 번 더 누르면 시스템 트레이로 최소화됩니다. |
| 트레이로 최소화 / 완전 종료 | `Ctrl + Q`를 짧게 누르기 / 3초간 누르기 |
| 왼쪽 탭 / 오른쪽 탭 / 1~10번째 탭으로 이동 | `Ctrl + PgUp` / `Ctrl + PgDn` / `Ctrl + 1`~`0` |
| 환경 설정 (아이콘·글자 크기 · 단축키 · 기본 뷰어) | `Ctrl + ,` |
| 본문 검색 / 왼쪽 탐색 창 토글 | `Ctrl + F` / `Ctrl + B` |
| 증거번호 찍기 / 도장 날인 | `E` / `D` |
| 1페이지 / 2페이지 / 3페이지 보기 | `Alt + 1` / `Alt + 2` / `Alt + 3` |
| 페이지 회전 / 삭제 | `R` / `Delete` |
| 실행 취소 / 다시 실행 | `Ctrl + Z` / `Ctrl + Y` |

단축키는 **설정**(`Ctrl + ,`)에서 변경할 수 있습니다.

## 직접 빌드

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
