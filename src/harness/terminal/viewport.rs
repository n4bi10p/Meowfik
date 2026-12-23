use super::*;
use jpeg_decoder::PixelFormat;
use ratatui::widgets::{Block, Borders, Clear};

struct Pixels {
    data: Vec<u8>,
    width: usize,
    height: usize,
    channels: usize,
}

impl Pixels {
    fn read(viewport: &browser::Viewport) -> Result<Self> {
        let bytes = viewport.bytes()?;
        let mut decoder = viewport.decoder(&bytes)?;
        let info = decoder.info().context("missing viewport image metadata")?;
        let channels = match info.pixel_format {
            PixelFormat::RGB24 => 3,
            PixelFormat::L8 => 1,
            _ => bail!("unsupported viewport color format"),
        };
        let (width, height) = decoder.scale(320, 180)?;
        let (width, height) = (usize::from(width), usize::from(height));
        let data = decoder.decode()?;
        ensure!(
            width > 0 && height > 0 && data.len() == width * height * channels,
            "invalid decoded browser viewport"
        );
        Ok(Self {
            data,
            width,
            height,
            channels,
        })
    }

    fn rgb(&self, x: usize, y: usize) -> Color {
        let index = (y * self.width + x) * self.channels;
        let red = self.data[index];
        if self.channels == 1 {
            Color::Rgb(red, red, red)
        } else {
            Color::Rgb(red, self.data[index + 1], self.data[index + 2])
        }
    }

    fn draw(&self, f: &mut Frame, area: Rect) {
        let cols = usize::from(area.width)
            .min(usize::from(area.height) * 2 * self.width / self.height)
            .max(1);
        let rows = (cols * self.height)
            .div_ceil(2 * self.width)
            .min(area.height.into())
            .max(1);
        let left = area.x + (area.width - cols as u16) / 2;
        let top = area.y + (area.height - rows as u16) / 2;
        let vertical_samples = rows * 2;
        for y in 0..rows {
            let upper = (y * 2) * self.height / vertical_samples;
            let lower = (y * 2 + 1) * self.height / vertical_samples;
            for x in 0..cols {
                let sample = x * self.width / cols;
                if let Some(cell) = f.buffer_mut().cell_mut((left + x as u16, top + y as u16)) {
                    cell.set_symbol("▀")
                        .set_fg(self.rgb(sample, upper))
                        .set_bg(self.rgb(sample, lower));
                }
            }
        }
    }
}

pub(super) struct Panel {
    worker: String,
    frame: browser::Viewport,
    pixels: Pixels,
    notice: Option<String>,
}

impl Panel {
    pub async fn open(client: &Client, thread: &str, worker: &str, session: &str) -> Result<Self> {
        let frame = tokio::time::timeout(
            Duration::from_secs(10),
            client.browser_frame(worker, thread, session),
        )
        .await
        .context("browser viewport request timed out")??;
        let pixels = Pixels::read(&frame)?;
        Ok(Self {
            worker: worker.into(),
            frame,
            pixels,
            notice: None,
        })
    }

    pub async fn refresh(&mut self, client: &Client, thread: &str) {
        match Self::open(client, thread, &self.worker, &self.frame.session).await {
            Ok(fresh) => *self = fresh,
            Err(error) => self.notice = Some(clean(&error.to_string())),
        }
    }

    pub fn draw(&self, f: &mut Frame, reconnecting: bool) {
        let area = f.area();
        f.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(RULE)
            .bg(BG)
            .title(" Browser viewport ".fg(GOLD).bold());
        let content = block.inner(area);
        f.render_widget(block, area);
        if content.height < 5 || content.width < 14 {
            f.render_widget(Line::from("Resize terminal · Esc close"), content);
            return;
        }
        let line = |offset| Rect::new(content.x, content.y + offset, content.width, 1);
        let seconds = self.frame.captured_at % 86400;
        let status = format!(
            "Frame {} · {:02}:{:02}:{:02} UTC · {} control · epoch {}",
            self.frame.sequence,
            seconds / 3600,
            seconds / 60 % 60,
            seconds % 60,
            self.frame.controller,
            self.frame.epoch
        );
        f.render_widget(Line::from(status).fg(MINT), line(0));
        f.render_widget(Line::from(clean(&self.frame.source)).fg(MUTED), line(1));
        self.pixels.draw(
            f,
            Rect::new(content.x, content.y + 2, content.width, content.height - 4),
        );
        if reconnecting {
            f.render_widget(
                Line::from("Gateway disconnected · last captured frame").fg(RED),
                line(content.height - 2),
            );
        } else if let Some(error) = &self.notice {
            f.render_widget(Line::from(error.as_str()).fg(RED), line(content.height - 2));
        }
        f.render_widget(
            Line::from("r refresh · Esc close").fg(MUTED),
            line(content.height - 1),
        );
    }
}
