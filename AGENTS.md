# SuperPDF 작업 규칙

## "빌드 배포해" 요청 시 실행 절차

사용자가 **"빌드 배포해"**(또는 유사한 빌드·배포 지시)를 요청하면 아래 순서대로 진행한다. **PR(Pull Request)은 절대 생성하지 않는다.**

1. **검증 및 릴리스 빌드**
   - `cargo test -p superpdf-core` 및 `apps/desktop`에서 `npm run check` 실행
   - `apps/desktop`에서 `npm run tauri build`로 릴리스 바이너리(`SuperPDF.exe`, NSIS, MSI) 빌드 및 로컬 `release/`·설치 경로 반영
2. **커밋 및 푸시**
   - 최신 변경 사항을 명확한 메시지로 커밋하고 원격(`origin`)에 푸시
3. **`main` 병합 및 푸시 (PR 금지)**
   - 작업 브랜치가 `main`이 아닌 경우 `main`으로 체크아웃해 최신 변경을 직접 병합하고 `origin/main`에 푸시
   - 이미 `main` 브랜치라면 바로 `origin/main`에 푸시
   - 어떤 경우에도 GitHub PR은 생성하지 않음
