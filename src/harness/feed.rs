use super::*;
use client::{Client, Socket, receive};
use tokio_tungstenite::tungstenite::Error;

pub enum Update {
    Event(Event),
    Disconnected,
    Connected,
}

/// Resume a read-only subscription without resending any turn or approval.
pub struct Feed {
    client: Client,
    thread: String,
    cursor: u64,
    socket: Option<Socket>,
}

impl Feed {
    pub async fn open(client: Client, thread: String, cursor: u64) -> Result<Self> {
        let socket = client.feed(&thread, cursor).await?;
        Ok(Self {
            client,
            thread,
            cursor,
            socket: Some(socket),
        })
    }

    pub async fn next(&mut self) -> Result<Update> {
        let Some(socket) = &mut self.socket else {
            let mut delay = Duration::from_millis(250);
            loop {
                tokio::time::sleep(delay).await;
                match self.client.feed(&self.thread, self.cursor).await {
                    Ok(socket) => {
                        self.socket = Some(socket);
                        return Ok(Update::Connected);
                    }
                    Err(error) if permanent_handshake_error(&error) => return Err(error),
                    Err(_) => delay = (delay * 2).min(Duration::from_secs(8)),
                }
            }
        };

        loop {
            let event = match receive::<Event>(socket).await {
                Ok(event) => event,
                Err(error) if error.downcast_ref::<serde_json::Error>().is_some() => {
                    return Err(error);
                }
                Err(_) => {
                    self.socket = None;
                    return Ok(Update::Disconnected);
                }
            };
            if event.seq <= self.cursor {
                continue;
            }
            ensure!(
                self.cursor.checked_add(1) == Some(event.seq),
                "journal sequence gap after {}",
                self.cursor
            );
            self.cursor = event.seq;
            return Ok(Update::Event(event));
        }
    }
}

pub(super) fn permanent_handshake_error(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref::<Error>(),Some(Error::Http(response)) if response.status().is_client_error() && !matches!(response.status().as_u16(),408|429))
}
