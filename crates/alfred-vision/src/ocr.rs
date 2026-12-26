//! Text recognition.
use alfred_core::Res;
use alfred_core::services::OcrLine;

/// One entry per line of text. An image that cannot be read has none.
#[cfg(target_os = "macos")]
pub fn read(image: &[u8]) -> Res<Vec<OcrLine>> {
    use objc2::AnyThread;
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSArray, NSData, NSDictionary};
    use objc2_vision::{
        VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
    };

    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setAutomaticallyDetectsLanguage(true);
        let handler = VNImageRequestHandler::initWithData_options(
            VNImageRequestHandler::alloc(),
            &NSData::with_bytes(image),
            &NSDictionary::new(),
        );
        let base: &VNRequest = &request;
        if let Err(e) = handler.performRequests_error(&NSArray::from_slice(&[base])) {
            log::warn!("ocr failed: {}", e.localizedDescription());
            return Ok(vec![]);
        }
        let mut lines = vec![];
        for seen in request.results().iter().flat_map(|r| r.iter()) {
            let Some(best) = seen.topCandidates(1).firstObject() else { continue };
            // SAFETY: a plain getter on a finished observation.
            let b = unsafe { seen.boundingBox() };
            let text = best.string().to_string();
            lines.push(from_bottom_left(text, b.origin.x, b.origin.y, b.size.width, b.size.height));
        }
        Ok(lines)
    })
}
#[cfg(not(target_os = "macos"))]
pub fn read(_image: &[u8]) -> Res<Vec<OcrLine>> {
    Err(alfred_core::AlfredError::unsupported())
}

/// Vision counts from the bottom left corner, everybody else from the top left.
#[cfg(any(target_os = "macos", test))]
fn from_bottom_left(text: String, x: f64, y: f64, w: f64, h: f64) -> OcrLine {
    OcrLine { text, x: x as f32, y: (1.0 - y - h) as f32, w: w as f32, h: h as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boxes_turn_upside_down() {
        let line = from_bottom_left("Save".into(), 0.1, 0.7, 0.2, 0.2);
        assert!((line.y - 0.1).abs() < 1e-6 && (line.x, line.w, line.h) == (0.1, 0.2, 0.2));
    }

    /// tests/hello.png: "Hello world" in the system font near the top left of a white page.
    #[cfg(target_os = "macos")]
    #[test]
    fn reads_real_text_from_a_picture() {
        let page = image::load_from_memory(include_bytes!("../tests/hello.png")).unwrap();
        let lines = read(&crate::fit_jpeg(page).unwrap()).unwrap();
        let [hit] = lines.as_slice() else { panic!("read {lines:?}") };
        assert_eq!(hit.text, "Hello world");
        let centre = (hit.x + hit.w / 2.0, hit.y + hit.h / 2.0);
        assert!((centre.0 - 0.24).abs() < 0.03 && (centre.1 - 0.16).abs() < 0.03, "{hit:?}");
        assert_eq!(read(b"junk").unwrap(), []);
    }
}
