use super::*;
use jpeg_decoder::PixelFormat;
use ratatui::widgets::{Block, Borders, Clear};
use tokio::{task::JoinHandle, time::Instant};

const WATCH_INTERVAL: Duration = Duration::from_secs(1);
const CAPTURE_INTERVAL: Duration = Duration::from_millis(500);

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

struct Displayed {
    frame: browser::Viewport,
    pixels: Pixels,
    received: Instant,
}

impl Displayed {
    async fn decode(frame: browser::Viewport) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            let pixels = Pixels::read(&frame)?;
            Ok(Self {
                frame,
                pixels,
                received: Instant::now(),
            })
        })
        .await?
    }
}

enum Reply {
    Frame(Displayed),
    ControlChanged,
    Scrolled {
        image: Option<Displayed>,
        movement: String,
    },
}

struct Job {
    reply: JoinHandle<Result<Reply>>,
    capture: bool,
}

pub(super) struct Panel {
    worker: String,
    session: String,
    image: Option<Displayed>,
    job: Option<Job>,
    live: bool,
    notice: Option<(String, Color)>,
    scroll_ready: bool,
}

impl Panel {
    pub fn new(worker: &str, session: &str, live: bool) -> Self {
        Self {
            worker: worker.into(),
            session: session.into(),
            image: None,
            job: None,
            live,
            notice: None,
            scroll_ready: false,
        }
    }

    async fn capture(
        client: &Client,
        worker: &str,
        thread: &str,
        session: &str,
    ) -> Result<Displayed> {
        let frame = tokio::time::timeout(
            Duration::from_secs(10),
            client.browser_frame(worker, thread, session),
        )
        .await
        .context("Browser viewport request timed out")??;
        Displayed::decode(frame).await
    }

    fn start(&mut self, capture: bool, job: impl Future<Output = Result<Reply>> + Send + 'static) {
        self.scroll_ready = false;
        self.notice = Some(("Waiting for browser worker…".into(), MUTED));
        self.job = Some(Job {
            reply: tokio::spawn(job),
            capture,
        });
    }

    fn available(&mut self) -> bool {
        if self.job.is_none() {
            return true;
        }
        self.notice = Some(("Browser request in progress".into(), GOLD));
        false
    }

    fn earliest(&self, interval: Duration) -> Instant {
        self.image
            .as_ref()
            .map_or_else(Instant::now, |image| image.received + interval)
    }

    pub fn refresh(&mut self, client: &Client, thread: &str) {
        if !self.available() {
            return;
        }
        let earliest = self.earliest(CAPTURE_INTERVAL);
        let (client, worker, thread, session) = (
            client.clone(),
            self.worker.clone(),
            thread.to_owned(),
            self.session.clone(),
        );
        self.start(true, async move {
            tokio::time::sleep_until(earliest).await;
            Ok(Reply::Frame(
                Self::capture(&client, &worker, &thread, &session).await?,
            ))
        });
    }

    pub fn toggle_live(&mut self) {
        self.live = !self.live;
    }

    pub fn watch(&mut self, client: &Client, thread: &str) -> bool {
        if self.watch_due() {
            self.refresh(client, thread);
            return true;
        }
        false
    }

    fn watch_due(&self) -> bool {
        self.live
            && self.job.is_none()
            && self
                .image
                .as_ref()
                .is_none_or(|image| image.received.elapsed() >= WATCH_INTERVAL)
    }

    pub async fn settle(&mut self, client: &Client, thread: &str) -> bool {
        let Some(job) = self.job.take_if(|job| job.reply.is_finished()) else {
            return false;
        };
        let result = match job.reply.await {
            Ok(Ok(Reply::Frame(image))) => self.display(image),
            Ok(Ok(Reply::Scrolled { image, movement })) => match image {
                Some(image) => self.display(image).map(|()| {
                    self.notice = Some((movement, MINT));
                }),
                None => {
                    self.live = false;
                    self.notice = Some((format!("{movement} · Press R for a viewport"), GOLD));
                    Ok(())
                }
            },
            Ok(Ok(Reply::ControlChanged)) => {
                self.refresh(client, thread);
                Ok(())
            }
            Ok(Err(error)) => Err(error),
            Err(error) => Err(error.into()),
        };
        if let Err(error) = result {
            self.live = false;
            self.notice = Some((clean(&error.to_string()), RED));
        }
        true
    }

    fn display(&mut self, image: Displayed) -> Result<()> {
        ensure!(
            self.image.as_ref().is_none_or(|previous| {
                image.frame.sequence > previous.frame.sequence
                    && image.frame.epoch >= previous.frame.epoch
            }),
            "Browser returned an old frame. Press R to refresh."
        );
        self.image = Some(image);
        self.scroll_ready = true;
        self.notice = None;
        Ok(())
    }

    pub fn disconnect(&mut self) {
        self.leave();
        self.live = false;
        self.scroll_ready = false;
        self.notice = Some(("Refresh to inspect the current page".into(), GOLD));
    }

    fn leave(&mut self) {
        // Once requested, input retains its response path so the gateway can retire stale reviews.
        if let Some(job) = self.job.take()
            && job.capture
        {
            job.reply.abort();
        }
    }

    pub fn change_control(
        &mut self,
        client: &Client,
        thread: &str,
        action: browser::ControlCommand,
    ) {
        if !self.available() {
            return;
        }
        let control = browser::Control {
            action,
            thread: thread.into(),
            session: self.session.clone(),
        };
        let (client, worker) = (client.clone(), self.worker.clone());
        self.start(false, async move {
            tokio::time::timeout(Duration::from_secs(17), client.browser(&worker, control))
                .await
                .context("Browser control reply timed out. Refresh the viewport.")??;
            Ok(Reply::ControlChanged)
        });
    }

    pub fn scroll(&mut self, client: &Client, thread: &str, direction: browser::Direction) {
        if !self.available() {
            return;
        }
        let Some(image) = self.image.as_ref().filter(|_| self.scroll_ready) else {
            self.notice = Some(("Press R to refresh before scrolling".into(), GOLD));
            return;
        };
        if image.frame.controller != "operator" {
            self.notice = Some(("Press T to take control before scrolling".into(), GOLD));
            return;
        }
        let request = browser::ScrollRequest {
            thread: thread.into(),
            session: self.session.clone(),
            epoch: image.frame.epoch,
            sequence: image.frame.sequence,
            direction,
        };
        let earliest = self.earliest(Duration::from_millis(250));
        let (client, worker) = (client.clone(), self.worker.clone());
        self.start(false, async move {
            tokio::time::sleep_until(earliest).await;
            let reply = tokio::time::timeout(
                Duration::from_secs(17),
                client.browser_scroll(&worker, request),
            )
            .await
            .context("Scroll reply timed out. Refresh to inspect the page.")??;
            let movement = reply.movement.display();
            let image = match reply.viewport {
                Some(frame) => Some(Displayed::decode(frame).await.context(movement.clone())?),
                None => None,
            };
            Ok(Reply::Scrolled { image, movement })
        });
    }

    pub fn draw(&self, f: &mut Frame, reconnecting: bool, reviewing: bool) {
        let area = f.area();
        f.render_widget(Clear, area);
        let mode = if self.live {
            "Live · max 1 fps"
        } else {
            "Still"
        };
        let review = if reviewing { " · Review waiting" } else { "" };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(RULE)
            .bg(BG)
            .title(
                format!(" Browser viewport · {mode}{review} ")
                    .fg(GOLD)
                    .bold(),
            );
        let content = block.inner(area);
        f.render_widget(block, area);
        if content.height < 5 || content.width < 14 {
            f.render_widget(Line::from("Resize terminal · Esc close"), content);
            return;
        }
        let line = |offset| Rect::new(content.x, content.y + offset, content.width, 1);
        if let Some(image) = &self.image {
            let frame = &image.frame;
            let seconds = frame.captured_at % 86400;
            let status = format!(
                "Frame {} · {:02}:{:02}:{:02} UTC · {} control · epoch {}",
                frame.sequence,
                seconds / 3600,
                seconds / 60 % 60,
                seconds % 60,
                frame.controller,
                frame.epoch
            );
            f.render_widget(Line::from(status).fg(MINT), line(0));
            f.render_widget(Line::from(clean(&frame.source)).fg(MUTED), line(1));
            image.pixels.draw(
                f,
                Rect::new(content.x, content.y + 2, content.width, content.height - 4),
            );
        }
        if reconnecting {
            f.render_widget(
                Line::from("Gateway disconnected · last captured frame").fg(RED),
                line(content.height - 2),
            );
        } else if let Some((notice, color)) = &self.notice {
            f.render_widget(
                Line::from(notice.as_str()).fg(*color),
                line(content.height - 2),
            );
        }
        let controls = if content.width >= 79 {
            "PgUp/PgDn scroll · T take · H hand back · R refresh · L live · Esc close"
        } else {
            "Esc · PgUp/PgDn · T · H · R · L live"
        };
        f.render_widget(Line::from(controls).fg(MUTED), line(content.height - 1));
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.leave();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(epoch: u32, sequence: u32) -> Displayed {
        Displayed {
            frame: serde_json::from_value(json!({
                "session": "session", "source": "https://example.org/", "epoch": epoch,
                "controller": "operator", "captured_at": 1, "sequence": sequence,
                "sha256": "0".repeat(64), "capture": {"width": 1, "height": 1, "jpeg": "unused"}
            }))
            .unwrap(),
            pixels: Pixels {
                data: vec![0],
                width: 1,
                height: 1,
                channels: 1,
            },
            received: Instant::now(),
        }
    }

    #[test]
    fn a_late_frame_cannot_replace_the_current_observation() {
        let mut panel = Panel::new("worker", "session", true);
        panel.image = Some(image(3, 8));
        for old in [image(3, 8), image(3, 7), image(2, 9)] {
            assert!(panel.display(old).is_err());
        }
        let frame = &panel.image.as_ref().unwrap().frame;
        assert_eq!((frame.epoch, frame.sequence), (3, 8));
    }

    #[tokio::test]
    async fn closing_a_busy_panel_cancels_capture_without_waiting_for_a_frame() {
        let mut panel = Panel::new("worker", "session", true);
        let (sent, done) = tokio::sync::oneshot::channel::<()>();
        assert!(
            panel.watch_due(),
            "live preview may retry without a prior frame"
        );
        panel.start(true, async move {
            let _sent = sent;
            std::future::pending().await
        });
        assert!(!panel.available());
        assert!(
            !panel.watch_due(),
            "the outstanding capture occupies the slot"
        );
        panel.toggle_live();
        assert!(!panel.watch_due());
        drop(panel);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), done)
                .await
                .expect("closing panel must release the pending capture")
                .is_err()
        );
    }

    #[tokio::test]
    async fn leaving_the_panel_preserves_the_response_path_for_operator_input() {
        let mut panel = Panel::new("worker", "session", true);
        let (start, input) = tokio::sync::oneshot::channel::<()>();
        let (reply, received) = tokio::sync::oneshot::channel::<()>();
        panel.start(false, async move {
            input.await?;
            reply.send(()).unwrap();
            Ok(Reply::ControlChanged)
        });
        drop(panel);
        start.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(1), received)
            .await
            .unwrap()
            .unwrap();
    }
}
