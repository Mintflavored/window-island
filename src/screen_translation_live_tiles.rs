use super::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TileRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl TileRect {
    fn new(bounds: [f32; 4], size: (i32, i32)) -> Option<Self> {
        let rect = block_rect(bounds, size);
        let tile = Self {
            left: rect.left.floor() as i32,
            top: rect.top.floor() as i32,
            right: rect.right.ceil() as i32,
            bottom: rect.bottom.ceil() as i32,
        };
        (tile.left < tile.right && tile.top < tile.bottom).then_some(tile)
    }

    fn width(self) -> i32 {
        self.right - self.left
    }
    fn height(self) -> i32 {
        self.bottom - self.top
    }
}

#[derive(PartialEq, Eq, Hash)]
struct TileKey {
    rect: TileRect,
    text: String,
}

#[derive(Default)]
pub(super) struct Tiles {
    current: HashMap<TileKey, i32>,
    next_id: i32,
}

impl Tiles {
    /// Each packet gives the paint order. Cached entries carry only their ID.
    pub(super) fn update(
        &mut self,
        size: (i32, i32),
        visible: &[screen_ocr::TextLine],
    ) -> Option<Vec<u8>> {
        let mut keys = HashSet::with_capacity(visible.len());
        let ordered: Vec<_> = visible
            .iter()
            .filter_map(|line| {
                let rect = TileRect::new(line.bounds, size)?;
                keys.insert((rect, line.text.as_str())).then(|| TileKey {
                    rect,
                    text: line.text.clone(),
                })
            })
            .collect();

        let mut packet = Vec::with_capacity(5 + ordered.len() * 8);
        packet.push(b'P');
        packet.extend_from_slice(&i32::try_from(ordered.len()).ok()?.to_le_bytes());
        let mut font = None;
        let mut next = HashMap::with_capacity(ordered.len());
        for key in ordered {
            if let Some(&id) = self.current.get(&key) {
                packet.extend_from_slice(&id.to_le_bytes());
                packet.extend_from_slice(&0_i32.to_le_bytes());
                next.insert(key, id);
                continue;
            }

            self.next_id = self.next_id.checked_add(1)?;
            let id = self.next_id;
            let rect = key.rect;
            let typeface = match &font {
                Some(typeface) => typeface,
                None => font.insert(FontMgr::default().match_family_style("Segoe UI", FontStyle::normal())?),
            };
            let mut surface =
                skia_safe::surfaces::raster_n32_premul((rect.width(), rect.height()))?;
            let canvas = surface.canvas();
            canvas.clear(Color::MAGENTA);
            draw_block(
                canvas,
                typeface,
                Rect::from_wh(rect.width() as f32, rect.height() as f32),
                &key.text,
            );
            let png = surface
                .image_snapshot()
                .encode(None, EncodedImageFormat::PNG, None)?;
            packet.extend_from_slice(&id.to_le_bytes());
            packet.extend_from_slice(&i32::try_from(png.as_bytes().len()).ok()?.to_le_bytes());
            packet.extend_from_slice(&rect.left.to_le_bytes());
            packet.extend_from_slice(&rect.top.to_le_bytes());
            packet.extend_from_slice(png.as_bytes());
            next.insert(key, id);
        }
        self.current = next;
        Some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    fn entries(data: &[u8]) -> Vec<(i32, bool)> {
        let mut input = Cursor::new(&data[1..]);
        let read = |input: &mut Cursor<&[u8]>| {
            let mut bytes = [0; 4];
            input.read_exact(&mut bytes).unwrap();
            i32::from_le_bytes(bytes)
        };
        let count = read(&mut input);
        let records = (0..count)
            .map(|_| {
                let id = read(&mut input);
                let length = read(&mut input);
                if length > 0 {
                    let x = read(&mut input);
                    let y = read(&mut input);
                    assert!(x >= 0 && y >= 0);
                    input.set_position(input.position() + length as u64);
                }
                (id, length > 0)
            })
            .collect();
        assert_eq!(input.position() as usize, data.len() - 1);
        records
    }

    #[test]
    #[ignore = "runs the native overlay against generated capture data"]
    fn native_capture_and_tiles_on_generated_images() {
        let script = include_str!("../assets/screen_translation_live.ps1");
        let invocation = format!("& {{\n{script}\n}} -SelfTest");
        for (width, height) in [(1920_i32, 1080_i32), (3840, 2160)] {
            let mut child = screen_search::powershell_script(&invocation)
                .unwrap()
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut input = child.stdin.take().unwrap();
            for value in [-450_i32, 60, width, height] {
                input.write_all(&value.to_le_bytes()).unwrap();
            }
            let mut tiles = Tiles::default();
            let line = |text: &str, y| screen_ocr::TextLine {
                text: text.into(),
                bounds: [0.1, y, 0.35, y + 0.03],
            };
            let rows = [line("Первая строка", 0.15), line("Вторая строка", 0.25)];
            input
                .write_all(&tiles.update((width, height), &rows).unwrap())
                .unwrap();
            input
                .write_all(
                    &tiles
                        .update(
                            (width, height),
                            &[
                                line("Первая строка", 0.15),
                                line("Обновлённая строка", 0.25),
                            ],
                        )
                        .unwrap(),
                )
                .unwrap();
            input
                .write_all(&tiles.update((width, height), &[]).unwrap())
                .unwrap();
            drop(input);
            let output = child.wait_with_output().unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "native probe failed: {stdout}");
            assert!(
                stdout.contains("native_live_translation_overlay=ok"),
                "{stdout}"
            );
            print!("{stdout}");
        }
    }

    #[test]
    fn only_changed_live_rows_send_an_image() {
        let mut tiles = Tiles::default();
        let size = (3840, 2160);
        let line = |text: &str, y| screen_ocr::TextLine {
            text: text.into(),
            bounds: [0.1, y, 0.3, y + 0.02],
        };
        let first = tiles
            .update(size, &[line("Первая", 0.2), line("Вторая", 0.3)])
            .unwrap();
        let first_ids = entries(&first);
        assert_eq!(first_ids, [(1, true), (2, true)]);

        let second = tiles
            .update(size, &[line("Первая", 0.2), line("Новая", 0.3)])
            .unwrap();
        assert_eq!(entries(&second), [(1, false), (3, true)]);
        assert!(second.len() < first.len());

        let retained = tiles.update(size, &[line("Первая", 0.2)]).unwrap();
        assert_eq!(entries(&retained), [(1, false)]);
        assert_eq!(retained.len(), 13);
        assert!(entries(&tiles.update(size, &[]).unwrap()).is_empty());
    }
}
