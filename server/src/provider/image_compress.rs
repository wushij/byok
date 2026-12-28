//! 发往非官方上游前，对超大 PNG data URL 做确定性缩放与 JPEG 转码。
//!
//! 复用仓库已有 `image` / `base64` / `sha2` 依赖（零新增依赖），遵循四条原则：
//! 1. 确定性输出：同一张原图字节永远生成完全一致的 JPEG 字节，保护上游前缀缓存。
//! 2. 严格降级：仅处理 >=180KB 的 `data:image/png;base64,...`；非 PNG、小图、
//!    像素超限、损坏数据或节省不足 10% 时一律原样保留，绝不阻断请求。
//! 3. 画质与白底保护：最长边 1600px（不超不缩放，超出双线性插值），JPEG 质量 82，
//!    透明区域合成到纯白背景，避免文字/UI 变黑。
//! 4. 内存与并发护栏：解码前校验像素上限（1600 万），最多 2 路并发解码，结果按
//!    SHA-256 有界缓存（含负缓存），第 2 轮起命中缓存零重复解码。

use std::{
    collections::HashMap,
    io::Cursor,
    sync::{Arc, OnceLock},
};

use base64::{engine::general_purpose::STANDARD as BASE64_STD, Engine as _};
use image::{
    codecs::jpeg::JpegEncoder, imageops::FilterType, ImageFormat, ImageReader, Rgb, RgbImage,
    RgbaImage,
};
use parking_lot::Mutex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

const PNG_PREFIX: &str = "data:image/png;base64,";
const JPEG_PREFIX: &str = "data:image/jpeg;base64,";

/// 仅对 >=180KB（约 135KB 原始 PNG）的 base64 PNG 执行转码。
const THRESHOLD_BYTES: usize = 180 * 1024;
/// 单张原始 PNG 解码前体积上限（20MB）。
const MAX_RAW_BYTES: usize = 20 * 1024 * 1024;
/// 单张 PNG 像素上限（1600 万像素，覆盖 4K 截图并防止解压炸弹）。
const MAX_PIXELS: u64 = 16_000_000;
/// 最长边上限：不超不缩放保持 1:1 锐利，超出等比双线性缩小。
const MAX_SIDE: u32 = 1600;
/// JPEG 编码质量：兼顾界面/代码小字清晰度与压缩率。
const JPEG_QUALITY: u8 = 82;

/// 至少节省 10% 才替换，避免无收益换格式。
const MIN_KEEP_NUM: usize = 9;
const MIN_KEEP_DEN: usize = 10;

/// 有界缓存上限：最多 64 张或 16MB。
const CACHE_MAX_ENTRIES: usize = 64;
const CACHE_MAX_BYTES: usize = 16 * 1024 * 1024;

struct CacheEntry {
    /// `None` 表示负缓存（已评估过且应保留原图）。
    compressed: Option<String>,
    bytes: usize,
    last_use: u64,
}

#[derive(Default)]
struct ImageCache {
    entries: HashMap<[u8; 32], CacheEntry>,
    bytes: usize,
    seq: u64,
}

impl ImageCache {
    fn get(&mut self, key: &[u8; 32]) -> Option<Option<String>> {
        let entry = self.entries.get_mut(key)?;
        self.seq = self.seq.wrapping_add(1);
        entry.last_use = self.seq;
        Some(entry.compressed.clone())
    }

    fn insert(&mut self, key: [u8; 32], compressed: Option<String>) {
        let entry_bytes = compressed.as_deref().map_or(0, str::len) + 64;
        if let Some(old) = self.entries.remove(&key) {
            self.bytes = self.bytes.saturating_sub(old.bytes);
        }
        self.seq = self.seq.wrapping_add(1);
        self.entries.insert(
            key,
            CacheEntry {
                compressed,
                bytes: entry_bytes,
                last_use: self.seq,
            },
        );
        self.bytes = self.bytes.saturating_add(entry_bytes);
        while self.entries.len() > CACHE_MAX_ENTRIES || self.bytes > CACHE_MAX_BYTES {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_use)
                .map(|(k, _)| *k)
            else {
                break;
            };
            if let Some(removed) = self.entries.remove(&oldest_key) {
                self.bytes = self.bytes.saturating_sub(removed.bytes);
            }
        }
    }
}

fn global_cache() -> &'static Mutex<ImageCache> {
    static CACHE: OnceLock<Mutex<ImageCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(ImageCache::default()))
}

fn decode_semaphore() -> &'static Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEM.get_or_init(|| Arc::new(Semaphore::new(2)))
}

/// 压缩出站 JSON 请求体中的超大 PNG data URL。
///
/// 同时兼容 OpenAI Chat（`messages[].content[].image_url`）与
/// OpenAI Responses（`input[].content[].image_url`）的对象及字符串写法，
/// 并保留 `detail` 等额外字段。
pub(crate) async fn compress_request_images(body: &mut Value) {
    let mut candidates = Vec::new();
    collect_candidate_urls(body, &mut candidates);
    if candidates.is_empty() {
        return;
    }

    let mut replacements: HashMap<[u8; 32], String> = HashMap::new();
    let mut count = 0usize;
    let mut cache_hits = 0usize;
    let mut before_bytes = 0usize;
    let mut after_bytes = 0usize;

    for raw_url in candidates {
        let key = sha256_key(&raw_url);
        if replacements.contains_key(&key) {
            continue;
        }
        let cached = global_cache().lock().get(&key);
        let (result, hit) = match cached {
            Some(entry) => (entry, true),
            None => {
                let permit = decode_semaphore().clone().acquire_owned().await.ok();
                let url_for_task = raw_url.clone();
                let transcoded = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    transcode_png_data_url(&url_for_task)
                })
                .await
                .ok()
                .flatten();
                global_cache().lock().insert(key, transcoded.clone());
                (transcoded, false)
            }
        };
        if let Some(next_url) = result {
            before_bytes += raw_url.len();
            after_bytes += next_url.len();
            count += 1;
            if hit {
                cache_hits += 1;
            }
            replacements.insert(key, next_url);
        }
    }

    if replacements.is_empty() {
        return;
    }
    apply_replacements(body, &replacements);
    tracing::info!(
        count,
        cache_hits,
        before_kb = before_bytes / 1024,
        after_kb = after_bytes / 1024,
        "compressed large outbound PNG images to JPEG"
    );
}

fn sha256_key(text: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher.finalize().into()
}

fn is_candidate_png(url: &str) -> bool {
    url.len() >= THRESHOLD_BYTES && url.starts_with(PNG_PREFIX)
}

fn collect_candidate_urls(body: &Value, out: &mut Vec<String>) {
    for array_key in ["messages", "input"] {
        let Some(items) = body.get(array_key).and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            let Some(parts) = item.get("content").and_then(Value::as_array) else {
                continue;
            };
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str);
                if !matches!(kind, Some("image_url" | "input_image")) {
                    continue;
                }
                let url = match part.get("image_url") {
                    Some(Value::String(text)) => Some(text.as_str()),
                    Some(Value::Object(obj)) => obj.get("url").and_then(Value::as_str),
                    _ => None,
                };
                if let Some(url) = url.filter(|url| is_candidate_png(url)) {
                    out.push(url.to_owned());
                }
            }
        }
    }
}

fn apply_replacements(body: &mut Value, replacements: &HashMap<[u8; 32], String>) {
    for array_key in ["messages", "input"] {
        let Some(items) = body.get_mut(array_key).and_then(Value::as_array_mut) else {
            continue;
        };
        for item in items {
            let Some(parts) = item.get_mut("content").and_then(Value::as_array_mut) else {
                continue;
            };
            for part in parts {
                let kind = part.get("type").and_then(Value::as_str);
                if !matches!(kind, Some("image_url" | "input_image")) {
                    continue;
                }
                match part.get_mut("image_url") {
                    Some(Value::String(text)) if is_candidate_png(text) => {
                        let key = sha256_key(text);
                        if let Some(next_url) = replacements.get(&key) {
                            *text = next_url.clone();
                        }
                    }
                    Some(Value::Object(obj)) => {
                        if let Some(Value::String(text)) = obj.get_mut("url") {
                            if is_candidate_png(text) {
                                let key = sha256_key(text);
                                if let Some(next_url) = replacements.get(&key) {
                                    *text = next_url.clone();
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

fn transcode_png_data_url(raw_url: &str) -> Option<String> {
    let b64 = raw_url.strip_prefix(PNG_PREFIX)?;
    if b64.is_empty() {
        return None;
    }
    let raw = BASE64_STD.decode(b64).ok()?;
    if raw.is_empty() || raw.len() > MAX_RAW_BYTES {
        return None;
    }
    let dim_reader = ImageReader::new(Cursor::new(&raw))
        .with_guessed_format()
        .ok()?;
    if dim_reader.format() != Some(ImageFormat::Png) {
        return None;
    }
    let (width, height) = dim_reader.into_dimensions().ok()?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return None;
    }
    let decoded = ImageReader::with_format(Cursor::new(&raw), ImageFormat::Png)
        .decode()
        .ok()?;
    let rgba = decoded.to_rgba8();
    let resized = resize_if_needed(rgba, MAX_SIDE);
    let rgb = flatten_onto_white(&resized);

    let mut jpeg_bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg_bytes, JPEG_QUALITY);
    encoder
        .encode(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;

    let b64_len = jpeg_bytes.len().div_ceil(3) * 4;
    let total_len = JPEG_PREFIX.len() + b64_len;
    if total_len.saturating_mul(MIN_KEEP_DEN) >= raw_url.len().saturating_mul(MIN_KEEP_NUM) {
        return None;
    }
    let mut out = String::with_capacity(total_len);
    out.push_str(JPEG_PREFIX);
    BASE64_STD.encode_string(&jpeg_bytes, &mut out);
    Some(out)
}

fn resize_if_needed(src: RgbaImage, max_side: u32) -> RgbaImage {
    let (w, h) = (src.width(), src.height());
    if w <= max_side && h <= max_side {
        return src;
    }
    let (nw, nh) = if w >= h {
        let nh = ((f64::from(h) * f64::from(max_side)) / f64::from(w))
            .round()
            .max(1.0) as u32;
        (max_side, nh)
    } else {
        let nw = ((f64::from(w) * f64::from(max_side)) / f64::from(h))
            .round()
            .max(1.0) as u32;
        (nw, max_side)
    };
    image::imageops::resize(&src, nw, nh, FilterType::Triangle)
}

fn flatten_onto_white(src: &RgbaImage) -> RgbImage {
    let (w, h) = (src.width(), src.height());
    RgbImage::from_fn(w, h, |x, y| {
        let p = src.get_pixel(x, y).0;
        let a = u16::from(p[3]);
        if a == 255 {
            return Rgb([p[0], p[1], p[2]]);
        }
        let blend = |ch: u8| -> u8 { ((u16::from(ch) * a + 255 * (255 - a) + 127) / 255) as u8 };
        Rgb([blend(p[0]), blend(p[1]), blend(p[2])])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::png::PngEncoder, ImageEncoder, Rgba};
    use serde_json::json;

    fn reset_cache() {
        *global_cache().lock() = ImageCache::default();
    }

    fn make_noisy_png(width: u32, height: u32, transparent_left: bool) -> String {
        let img = RgbaImage::from_fn(width, height, |x, y| {
            let a = if transparent_left && x < width / 4 {
                0
            } else {
                255
            };
            let seed = x
                .wrapping_mul(2_654_435_761)
                .wrapping_add(y.wrapping_mul(1_597_334_677));
            let noise = (seed >> 16) as u8;
            Rgba([
                ((x * 7 + y * 3 + u32::from(noise)) % 256) as u8,
                ((x * 5 + y * 11 + u32::from(noise)) % 256) as u8,
                ((x * 13 + y * 2 + u32::from(noise)) % 256) as u8,
                a,
            ])
        });
        let mut png_bytes = Vec::new();
        PngEncoder::new(&mut png_bytes)
            .write_image(img.as_raw(), width, height, image::ExtendedColorType::Rgba8)
            .unwrap();
        let mut out = String::with_capacity(PNG_PREFIX.len() + png_bytes.len() * 2);
        out.push_str(PNG_PREFIX);
        BASE64_STD.encode_string(&png_bytes, &mut out);
        out
    }

    #[tokio::test]
    async fn compresses_resizes_flattens_and_caches_chat_and_responses_images() {
        reset_cache();
        let big_png = make_noisy_png(900, 1800, true);
        assert!(big_png.len() >= THRESHOLD_BYTES);

        let mut chat = json!({
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "image_url", "image_url": {"url": big_png, "detail": "original"}},
                    {"type": "image_url", "image_url": {"url": "data:image/jpeg;base64,AAAA"}}
                ]
            }]
        });
        compress_request_images(&mut chat).await;
        let out_url = chat["messages"][0]["content"][0]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(out_url.starts_with(JPEG_PREFIX));
        assert!(out_url.len() * MIN_KEEP_DEN < big_png.len() * MIN_KEEP_NUM);
        assert_eq!(
            chat["messages"][0]["content"][0]["image_url"]["detail"],
            "original"
        );
        assert_eq!(
            chat["messages"][0]["content"][1]["image_url"]["url"],
            "data:image/jpeg;base64,AAAA"
        );

        let raw_jpeg = BASE64_STD
            .decode(out_url.strip_prefix(JPEG_PREFIX).unwrap())
            .unwrap();
        let decoded = ImageReader::with_format(Cursor::new(&raw_jpeg), ImageFormat::Jpeg)
            .decode()
            .unwrap()
            .to_rgb8();
        assert_eq!((decoded.width(), decoded.height()), (800, 1600));
        let top_left = decoded.get_pixel(4, 4).0;
        assert!(
            top_left[0] > 245 && top_left[1] > 245 && top_left[2] > 245,
            "透明像素应合成到白底: {top_left:?}"
        );

        // Responses 格式命中缓存并产生完全一致的字节序列。
        let mut responses = json!({
            "input": [{
                "role": "user",
                "content": [
                    {"type": "input_image", "image_url": big_png}
                ]
            }]
        });
        compress_request_images(&mut responses).await;
        let cached_url = responses["input"][0]["content"][0]["image_url"]
            .as_str()
            .unwrap();
        assert_eq!(cached_url, out_url);
    }

    #[tokio::test]
    async fn skips_small_corrupt_and_excessive_pixel_pngs() {
        reset_cache();
        let small = format!("{PNG_PREFIX}{}", BASE64_STD.encode(b"tiny"));
        let corrupt = format!("{PNG_PREFIX}{}", "QUFB".repeat(THRESHOLD_BYTES / 4 + 8));
        let mut body = json!({
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "image_url", "image_url": {"url": small}},
                    {"type": "image_url", "image_url": {"url": corrupt}}
                ]
            }]
        });
        compress_request_images(&mut body).await;
        assert_eq!(body["messages"][0]["content"][0]["image_url"]["url"], small);
        assert_eq!(
            body["messages"][0]["content"][1]["image_url"]["url"],
            corrupt
        );

        // 构造 5000x5000 PNG IHDR，像素超限必须在解码前被拦截。
        let mut ihdr = vec![
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H',
            b'D', b'R', 0x00, 0x00, 0x13, 0x88, 0x00, 0x00, 0x13, 0x88, 8, 2, 0, 0, 0, 0, 0, 0, 0,
        ];
        ihdr.resize(THRESHOLD_BYTES, 0);
        let huge_url = format!("{PNG_PREFIX}{}", BASE64_STD.encode(&ihdr));
        assert!(transcode_png_data_url(&huge_url).is_none());
    }
}
