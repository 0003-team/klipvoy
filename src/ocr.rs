//! Offline OCR (`Windows.Media.Ocr`) + offline QR code decoding (`rqrr`) on captured screenshots.
//! Zero cloud calls, zero model downloads.

use std::path::Path;

/// Extract both QR payloads (if any) and OCR text from a screenshot image file.
pub fn recognize_image_file(path: &Path) -> Result<String, String> {
    let mut sections: Vec<String> = Vec::new();

    if let Some(qr_items) = decode_qr_codes(path) {
        for payload in qr_items {
            sections.push(format!("[QR] {payload}"));
        }
    }

    if let Ok(ocr_text) = recognize_windows_ocr(path) {
        if !ocr_text.is_empty() {
            sections.push(ocr_text);
        }
    }

    Ok(sections.join("\n"))
}

/// Pure-Rust offline QR code decoder (zero network, zero native C dependencies).
fn decode_qr_codes(path: &Path) -> Option<Vec<String>> {
    let img = image::open(path).ok()?.to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(img);
    let grids = prepared.detect_grids();
    if grids.is_empty() {
        return None;
    }

    let mut payloads = Vec::new();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            let trimmed = content.trim();
            if !trimmed.is_empty() && !payloads.iter().any(|p| p == trimmed) {
                payloads.push(trimmed.to_string());
            }
        }
    }

    if payloads.is_empty() {
        None
    } else {
        Some(payloads)
    }
}

#[cfg(windows)]
fn recognize_windows_ocr(path: &Path) -> Result<String, String> {
    use windows::core::HSTRING;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    let bytes = std::fs::read(path).map_err(|e| format!("OCR failed reading image: {e}"))?;
    if bytes.is_empty() {
        return Ok(String::new());
    }

    let stream = InMemoryRandomAccessStream::new()
        .map_err(|e| format!("OCR stream init failed: {e}"))?;
    let writer = DataWriter::CreateDataWriter(&stream)
        .map_err(|e| format!("OCR DataWriter failed: {e}"))?;
    writer
        .WriteBytes(&bytes)
        .map_err(|e| format!("OCR write bytes failed: {e}"))?;
    writer
        .StoreAsync()
        .map_err(|e| format!("OCR StoreAsync failed: {e}"))?
        .get()
        .map_err(|e| format!("OCR StoreAsync wait failed: {e}"))?;
    writer
        .DetachStream()
        .map_err(|e| format!("OCR DetachStream failed: {e}"))?;
    stream
        .Seek(0)
        .map_err(|e| format!("OCR Seek failed: {e}"))?;

    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(|e| format!("OCR BitmapDecoder failed: {e}"))?
        .get()
        .map_err(|e| format!("OCR BitmapDecoder wait failed: {e}"))?;
    let bitmap = decoder
        .GetSoftwareBitmapAsync()
        .map_err(|e| format!("OCR GetSoftwareBitmap failed: {e}"))?
        .get()
        .map_err(|e| format!("OCR GetSoftwareBitmap wait failed: {e}"))?;

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("OCR engine unavailable (install a Windows OCR language pack): {e}"))?;

    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("OCR RecognizeAsync failed: {e}"))?
        .get()
        .map_err(|e| format!("OCR RecognizeAsync wait failed: {e}"))?;

    let text: HSTRING = result
        .Text()
        .map_err(|e| format!("OCR result text failed: {e}"))?;
    Ok(text.to_string().trim().to_string())
}

#[cfg(not(windows))]
fn recognize_windows_ocr(_path: &Path) -> Result<String, String> {
    Ok(String::new())
}
