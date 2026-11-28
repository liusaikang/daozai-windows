//! 截图文字识别。每次只处理用户选中的区域，并使用 Windows 的本机语言包。

use image::{imageops, GrayImage, RgbaImage};
use windows::{
    core::Result as WindowsResult,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
};

struct OcrApartment;

impl Drop for OcrApartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

pub(super) fn recognize(image: &RgbaImage) -> Result<String, String> {
    if image.width() == 0 || image.height() == 0 {
        return Err("截图区域为空".into());
    }

    // 截图操作的独立线程负责 WinRT 初始化和等待，不阻塞托盘或岛体窗口。
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
        .map_err(|error| format!("无法启动本机文字识别：{error}"))?;
    let _apartment = OcrApartment;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let languages = OcrEngine::AvailableRecognizerLanguages()?;
            OcrEngine::TryCreateFromLanguage(&languages.GetAt(0)?)
        })
        .map_err(|_| "Windows 没有可用的文字识别语言包".to_owned())?;

    let limit = OcrEngine::MaxImageDimension().map_err(recognition_error)?;
    if limit == 0 {
        return Err("Windows 文字识别暂不可用".into());
    }
    let gray = fit_for_ocr(image, limit);
    let text = read_lines(&engine, &gray).map_err(recognition_error)?;
    if text.is_empty() {
        Err("截图中未识别到文字".into())
    } else {
        Ok(text)
    }
}

fn recognition_error(error: windows::core::Error) -> String {
    format!("截图文字识别失败：{error}")
}

fn fit_for_ocr(image: &RgbaImage, limit: u32) -> GrayImage {
    let gray = imageops::grayscale(image);
    let (width, height) = gray.dimensions();
    let longest = width.max(height);
    if longest <= limit {
        return gray;
    }
    let scale = |length: u32| ((u64::from(length) * u64::from(limit) / u64::from(longest)) as u32).max(1);
    imageops::resize(&gray, scale(width), scale(height), imageops::FilterType::Triangle)
}

fn read_lines(engine: &OcrEngine, image: &GrayImage) -> WindowsResult<String> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(image.as_raw())?;
    let buffer = writer.DetachBuffer()?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Gray8,
        image.width() as i32,
        image.height() as i32,
    )?;

    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let lines = result.Lines()?;
    let mut text = String::new();
    for index in 0..lines.Size()? {
        let line = lines.GetAt(index)?.Text()?.to_string_lossy();
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str("\r\n");
        }
        append_ocr_line(&mut text, line);
    }
    Ok(text)
}

fn append_ocr_line(text: &mut String, line: &str) {
    let is_han = |ch| matches!(ch, '\u{3400}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}');
    let mut chars = line.chars().peekable();
    let mut previous = None;
    while let Some(ch) = chars.next() {
        // Windows 会用空格分隔识别出的汉字。保留拉丁文词间距及成组的空格。
        if ch != ' ' || !previous.is_some_and(is_han) || !chars.peek().copied().is_some_and(is_han) {
            text.push(ch);
        }
        previous = Some(ch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_dimension_limit_preserves_aspect_and_thin_images() {
        assert_eq!(fit_for_ocr(&RgbaImage::new(201, 101), 100).dimensions(), (100, 50));
        assert_eq!(fit_for_ocr(&RgbaImage::new(1, 270), 100).dimensions(), (1, 100));
        assert_eq!(fit_for_ocr(&RgbaImage::new(50, 30), 100).dimensions(), (50, 30));
    }

    #[test]
    fn ocr_only_compacts_spaces_between_han_characters() {
        let mut text = String::new();
        append_ocr_line(&mut text, "截 图  文 字 Hello Windows 12345");
        assert_eq!(text, "截图  文字 Hello Windows 12345");
    }
}
