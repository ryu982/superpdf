use thiserror::Error;

#[derive(Debug, Error)]
pub enum SuperPdfError {
    #[error("입출력 오류: {0}")]
    Io(#[from] std::io::Error),

    #[error("PDF 처리 오류: {0}")]
    Pdf(String),

    #[error("이미지 처리 오류: {0}")]
    Image(String),

    #[error("문서 변환 오류 ({format}): {message}")]
    Conversion { format: String, message: String },

    #[error("지원하지 않는 파일 형식입니다: {0}")]
    UnsupportedFormat(String),

    #[error("암호화된 파일입니다. 암호를 해제한 뒤 다시 시도해 주세요: {0}")]
    EncryptedFile(String),

    #[error("파일이 손상되었거나 형식이 맞지 않아 열 수 없습니다: {0}")]
    Damaged(String),

    #[error("다른 프로그램이 원본 파일을 바꿔 지금은 저장할 수 없습니다. 새 내용이 화면에 나타나면 다시 저장해 주세요: {0}")]
    ChangedOnDisk(String),

    #[error("대상 탭 또는 페이지를 찾을 수 없습니다: {0}")]
    NotFound(String),

    #[error("잘못된 페이지 범위 형식입니다: {0}")]
    InvalidPageRange(String),

    #[error("내보낼 페이지가 없습니다.")]
    EmptyDocument,

    #[error("PDFium 렌더링 엔진을 사용할 수 없습니다: {0}")]
    RendererUnavailable(String),
}

pub type Result<T> = std::result::Result<T, SuperPdfError>;

/// Name of a file for messages to the reader.
pub(crate) fn file_label(path: &std::path::Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}
