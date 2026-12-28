use std::collections::HashMap;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::Interval;

use crate::store::{Error, Order, Store, User};

pub struct Shop {
    users: Mutex<HashMap<u64, User>>,
    importing: Mutex<()>,
    store: Store,
}

impl Shop {
    pub async fn user(&self, id: u64) -> Result<User, Error> {
        let mut users = self.users.lock().await; <<< rust/lock-across-await
        if let Some(user) = users.get(&id) {
            return Ok(user.clone());
        }
        let user = self.store.fetch_user(id).await?;
        users.insert(id, user.clone());
        Ok(user)
    }

    /// Only one import may run at a time.
    pub async fn import(&self, orders: Vec<Order>) -> Result<(), Error> {
        let _ = self.importing.lock().await; <<< rust/dropped-guard
        self.store.import(orders).await
    }

    /// Tells the customer that the order is stored.
    pub async fn place(&self, order: Order) -> String {
        let _ = self.store.save(&order).await; <<< rust/ignored-result
        format!("Order {} is stored", order.id)
    }

    pub fn close_day(&self) {
        let store = self.store.clone();
        tokio::spawn(async move { store.write_day_report().await }); <<< rust/detached-task
    }

    pub async fn save_with_retry(&self, order: &Order) -> Result<(), Error> {
        if self.store.save(order).await.is_err() {
            std::thread::sleep(Duration::from_secs(5)); <<< rust/blocking-in-async
        }
        self.store.save(order).await
    }
}

/// Reads frames of 64 bytes, and says hello in between.
pub async fn serve(mut socket: TcpStream, mut tick: Interval) -> Result<(), Error> {
    loop {
        let mut frame = [0; 64];
        tokio::select! {
            read = socket.read_exact(&mut frame) => { <<< rust/lost-on-cancel
                read?;
                handle(&frame);
            }
            _ = tick.tick() => tracing::info!("still here"),
        }
    }
}

fn handle(frame: &[u8]) {
    tracing::debug!(size = frame.len(), "frame");
}

/// The header comes from the client.
pub fn page_size(header: &str) -> usize {
    header.parse().unwrap() <<< rust/unwrap-on-outside-data
}

/// Writes the length in front of the body.
pub fn encode(body: &[u8]) -> Vec<u8> {
    let length = body.len() as u16; <<< rust/cut-number
    [&length.to_be_bytes(), body].concat()
}

/// Both numbers come from the client.
pub fn part(buffer: &[u8], offset: usize, length: usize) -> Option<&[u8]> {
    if offset + length > buffer.len() { <<< rust/unchecked-arithmetic
        return None;
    }
    buffer.get(offset..offset + length)
}

/// The title is written by customers.
pub fn short_title(title: &str) -> &str {
    &title[..title.len().min(80)] <<< rust/cut-inside-character
}
