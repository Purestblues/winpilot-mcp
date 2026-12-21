use anyhow::Result;
use serde::Deserialize;
use serde_json::Value;

use crate::mcp::protocol::{encode_base64, ContentBlock, ToolCallResult};
use crate::win32::capture::{capture_window, default_max_edge, CaptureDelivery, CaptureResult};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureArgs {
    pub window_title: String,
    pub save_path: Option<String>,
    pub crop_region: Option<[i32; 4]>,
    #[serde(default)]
    pub delivery: CaptureDelivery,
    #[serde(default = "default_max_edge")]
    pub max_edge: u32,
}

pub fn append_image(capture: &mut CaptureResult, images: &mut Vec<ContentBlock>) {
    if let Some((mime_type, bytes)) = capture.inline_image.take() {
        capture.image_content_index = Some(images.len() + 1);
        images.push(ContentBlock::Image {
            data: encode_base64(&bytes),
            mime_type: mime_type.into(),
        });
    }
}

pub fn run(args: Value) -> Result<ToolCallResult> {
    let parsed: CaptureArgs = serde_json::from_value(args)?;
    let mut res = capture_window(
        &parsed.window_title,
        parsed.save_path.as_deref(),
        parsed.crop_region,
        parsed.delivery,
        parsed.max_edge,
    )?;
    let mut images = Vec::new();
    append_image(&mut res, &mut images);
    let mut result = ToolCallResult::text(serde_json::to_string(&res)?);
    result.content.extend(images);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win32::capture::validate_capture_options;
    use serde_json::json;

    #[test]
    fn capture_defaults_and_preflight() {
        let args: CaptureArgs = serde_json::from_value(json!({"window_title":"fixture"})).unwrap();
        assert_eq!(args.delivery, CaptureDelivery::File);
        assert_eq!(args.max_edge, 1024);
        for edge in [256, 768, 1024] {
            validate_capture_options(CaptureDelivery::Inline, edge, None).unwrap();
        }
        for edge in [0, 255, 1025, u32::MAX] {
            assert!(validate_capture_options(CaptureDelivery::Both, edge, None).is_err());
        }
        for path in ["", "image.png"] {
            assert!(validate_capture_options(CaptureDelivery::Inline, 768, Some(path)).is_err());
        }
        assert!(
            run(json!({"window_title":"", "delivery":"inline", "save_path":"x.png"}))
                .unwrap_err()
                .to_string()
                .contains("save_path")
        );
    }

    #[test]
    fn native_images_are_indexed_and_not_duplicated_in_text() {
        let mut capture = CaptureResult {
            status: "ok",
            image_path: None,
            width: 1,
            height: 1,
            original_size: [1, 1],
            image_content_index: None,
            inline_image: Some(("image/png", vec![1, 2, 3])),
        };
        let mut images = Vec::new();
        append_image(&mut capture, &mut images);
        assert_eq!(capture.image_content_index, Some(1));
        append_image(&mut capture, &mut images);
        assert_eq!(images.len(), 1);
        capture.inline_image = Some(("image/jpeg", vec![4]));
        append_image(&mut capture, &mut images);
        assert_eq!(capture.image_content_index, Some(2));
        let text = serde_json::to_value(&capture).unwrap();
        assert!(text.get("inline_image").is_none());
        assert!(text.get("image_path").is_none());
        assert!(text.get("data").is_none());
        let blocks = serde_json::to_value(images).unwrap();
        assert_eq!(
            blocks[0],
            json!({"type":"image","mimeType":"image/png","data":"AQID"})
        );
        assert_eq!(
            blocks[1],
            json!({"type":"image","mimeType":"image/jpeg","data":"BA=="})
        );
    }
}
