use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    io::{self, Write},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use crossterm::{
    cursor::{MoveTo, RestorePosition, SavePosition},
    queue,
};
use ratatui::layout::Rect;

use crate::agent::Image;

const PROBE_ID: u32 = 1_342_177_281;

pub(in crate::commands::tui) fn preview_size(
    image: &Image,
    (cw, ch): (u32, u32),
    width: u16,
    height: u16,
) -> Option<(u16, u16)> {
    let columns = width.saturating_sub(3).min(60);
    let rows = height.saturating_sub(2).min(10);
    if columns == 0 || rows == 0 || image.width == 0 || image.height == 0 || cw == 0 || ch == 0 {
        return None;
    }
    let scale = (f64::from(columns) * f64::from(cw) / f64::from(image.width))
        .min(f64::from(rows) * f64::from(ch) / f64::from(image.height))
        .min(1.0);
    Some((
        (f64::from(image.width) * scale / f64::from(cw))
            .ceil()
            .clamp(1.0, f64::from(columns)) as u16,
        (f64::from(image.height) * scale / f64::from(ch))
            .ceil()
            .clamp(1.0, f64::from(rows)) as u16,
    ))
}

#[derive(Default)]
pub(super) struct Graphics {
    enabled: bool,
    placements: Vec<(u64, Rect, u32)>,
    thumbnails: HashMap<u64, Option<Thumbnail>>,
    next_id: u32,
}

impl Graphics {
    pub fn detect() -> Self {
        Self {
            enabled: probe(),
            next_id: PROBE_ID + 1,
            ..Self::default()
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn cell_size(&self) -> Option<(u32, u32)> {
        self.enabled.then(|| {
            crossterm::terminal::window_size()
                .ok()
                .and_then(|size| {
                    let w = size.width.checked_div(size.columns)?;
                    let h = size.height.checked_div(size.rows)?;
                    (w != 0 && h != 0).then_some((u32::from(w), u32::from(h)))
                })
                .unwrap_or((8, 16))
        })
    }

    pub fn sync<'a>(&mut self, images: impl Iterator<Item = (&'a Image, Rect)>) -> io::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        self.sync_to(images, &mut io::stderr().lock())
    }

    fn sync_to<'a>(
        &mut self,
        images: impl Iterator<Item = (&'a Image, Rect)>,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let visible: Vec<_> = images
            .map(|(image, rect)| {
                let mut hash = std::collections::hash_map::DefaultHasher::new();
                image.data_url.hash(&mut hash);
                (hash.finish(), image, rect)
            })
            .collect();
        self.thumbnails
            .retain(|key, _| visible.iter().any(|(hash, _, _)| hash == key));
        let mut next = Vec::new();
        for &(key, image, rect) in &visible {
            let Some(thumbnail) = self
                .thumbnails
                .entry(key)
                .or_insert_with(|| Thumbnail::new(image))
            else {
                continue;
            };
            let existing = self
                .placements
                .iter()
                .find(|&&(old_key, old_rect, _)| old_key == key && old_rect == rect);
            if let Some(&old) = existing {
                next.push(old);
                continue;
            }
            let id = self.next_id;
            self.next_id = self.next_id.checked_add(1).unwrap_or(PROBE_ID + 1);
            thumbnail.place(out, id, rect)?;
            next.push((key, rect, id));
        }
        for &(_, _, id) in &self.placements {
            if !next.iter().any(|&(_, _, next_id)| id == next_id) {
                write!(out, "\x1b_Ga=d,d=I,i={id},q=2\x1b\\")?;
            }
        }
        self.placements = next;
        out.flush()
    }
}

struct Thumbnail {
    width: u32,
    height: u32,
    rgba: String,
}

impl Thumbnail {
    fn new(image: &Image) -> Option<Self> {
        let (mime, data) = image.data_url.split_once(',')?;
        let format = match mime {
            "data:image/png;base64" => image::ImageFormat::Png,
            "data:image/jpeg;base64" => image::ImageFormat::Jpeg,
            "data:image/webp;base64" => image::ImageFormat::WebP,
            _ => return None,
        };
        if data.len() > crate::agent::image::MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return None;
        }
        let bytes = STANDARD.decode(data).ok()?;
        let mut reader = image::ImageReader::with_format(io::Cursor::new(bytes), format);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(16_384);
        limits.max_image_height = Some(16_384);
        limits.max_alloc = Some(128 * 1024 * 1024);
        reader.limits(limits);
        use image::ImageDecoder;
        let decoder = reader.into_decoder().ok()?;
        let (w, h) = decoder.dimensions();
        if u64::from(w) * u64::from(h) > 32_000_000 || decoder.total_bytes() > 128 * 1024 * 1024 {
            return None;
        }
        let pixels = image::DynamicImage::from_decoder(decoder)
            .ok()?
            .thumbnail(600, 240)
            .into_rgba8();
        Some(Self {
            width: pixels.width(),
            height: pixels.height(),
            rgba: STANDARD.encode(pixels.as_raw()),
        })
    }

    fn place(&self, out: &mut impl Write, id: u32, rect: Rect) -> io::Result<()> {
        queue!(out, SavePosition, MoveTo(rect.x, rect.y))?;
        let mut chunks = self.rgba.as_bytes().chunks(4096).peekable();
        if let Some(chunk) = chunks.next() {
            write!(
                out,
                "\x1b_Ga=T,f=32,t=d,s={},v={},i={id},c={},r={},C=1,q=2,m={};",
                self.width,
                self.height,
                rect.width,
                rect.height,
                u8::from(chunks.peek().is_some())
            )?;
            out.write_all(chunk)?;
            out.write_all(b"\x1b\\")?;
            while let Some(chunk) = chunks.next() {
                write!(out, "\x1b_Gm={};", u8::from(chunks.peek().is_some()))?;
                out.write_all(chunk)?;
                out.write_all(b"\x1b\\")?;
            }
        }
        queue!(out, RestorePosition)
    }
}

#[cfg(not(unix))]
fn probe() -> bool {
    false
}

#[cfg(unix)]
fn should_probe(term: Option<&str>, program: Option<&str>) -> bool {
    // Herdr identifies itself rather than the outer terminal and answers Kitty queries.
    matches!(term, Some("xterm-ghostty" | "xterm-kitty"))
        || matches!(program, Some("ghostty" | "WezTerm" | "herdr"))
}

#[cfg(unix)]
fn probe() -> bool {
    use std::{
        io::IsTerminal,
        os::fd::AsRawFd,
        time::{Duration, Instant},
    };
    let input = io::stdin();
    // Unknown terminal hosts keep the text layout without touching their input stream.
    let advertised = should_probe(
        std::env::var("TERM").ok().as_deref(),
        std::env::var("TERM_PROGRAM").ok().as_deref(),
    );
    if !advertised || !input.is_terminal() || !io::stderr().is_terminal() {
        return false;
    }
    let mut fd = libc::pollfd {
        fd: input.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // Do not probe if the user already has input queued.
    if unsafe { libc::poll(&mut fd, 1, 0) } != 0 {
        return false;
    }
    // DA follows the image query even on terminals that ignore Kitty APC sequences.
    let mut out = io::stderr().lock();
    if write!(
        out,
        "\x1b_Gi={PROBE_ID},a=q,t=d,f=24,s=1,v=1;AAAA\x1b\\\x1b[c"
    )
    .and_then(|_| out.flush())
    .is_err()
    {
        return false;
    }
    drop(out);
    let deadline = Instant::now() + Duration::from_millis(180);
    let mut response = Vec::new();
    while response.len() < 512 {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        // stdin is in raw mode and event handling has not started yet.
        if unsafe { libc::poll(&mut fd, 1, remaining.as_millis().max(1) as i32) } <= 0 {
            break;
        }
        let mut byte = 0u8;
        if unsafe { libc::read(fd.fd, (&mut byte as *mut u8).cast(), 1) } != 1 {
            break;
        }
        response.push(byte);
        if byte == b'c'
            && response
                .windows(3)
                .rposition(|w| w == b"\x1b[?")
                .is_some_and(|start| {
                    let parameters = &response[start + 3..response.len() - 1];
                    !parameters.is_empty()
                        && parameters.iter().all(|b| b.is_ascii_digit() || *b == b';')
                })
        {
            break;
        }
    }
    let expected = format!("\x1b_Gi={PROBE_ID};OK\x1b\\");
    response
        .windows(expected.len())
        .any(|window| window == expected.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn probes_herdr_even_when_it_hides_the_outer_terminal() {
        assert!(should_probe(Some("xterm-256color"), Some("herdr")));
        assert!(!should_probe(Some("xterm-256color"), None));
    }

    #[test]
    fn preview_lifecycle_only_writes_changes_and_deletes_its_own_images() {
        let image = Image::from_bytes(&crate::agent::image::tests::sample(image::ImageFormat::Png))
            .unwrap();
        let mut graphics = Graphics {
            next_id: 7,
            ..Graphics::default()
        };
        let rect = Rect::new(3, 5, 1, 1);
        let mut output = Vec::new();
        graphics
            .sync_to([(&image, rect)].into_iter(), &mut output)
            .unwrap();
        assert!(String::from_utf8_lossy(&output).contains("i=7,c=1,r=1,C=1"));
        output.clear();
        graphics
            .sync_to([(&image, rect)].into_iter(), &mut output)
            .unwrap();
        assert!(output.is_empty());
        graphics.sync_to(std::iter::empty(), &mut output).unwrap();
        assert_eq!(output, b"\x1b_Ga=d,d=I,i=7,q=2\x1b\\");
    }

    #[test]
    fn preview_fits_the_viewport_and_falls_back_when_too_small() {
        let image = Image {
            data_url: String::new(),
            width: 1200,
            height: 900,
        };
        assert_eq!(preview_size(&image, (8, 16), 100, 40), Some((27, 10)));
        assert_eq!(preview_size(&image, (8, 16), 100, 2), None);
    }
}
