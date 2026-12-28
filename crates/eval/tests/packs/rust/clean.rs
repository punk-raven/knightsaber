use std::collections::HashMap;
use std::time::Duration;

use tokio::sync::{Mutex, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Interval;

use crate::store::{Error, Order, Store, User};

pub struct Shop {
    users: Mutex<HashMap<u64, User>>,
    importing: Mutex<()>,
    store: Store,
}

impl Shop {
    pub async fn user(&self, id: u64) -> Result<User, Error> {
        if let Some(user) = self.users.lock().await.get(&id) {
            return Ok(user.clone());
        }
        let user = self.store.fetch_user(id).await?;
        self.users.lock().await.insert(id, user.clone());
        Ok(user)
    }

    /// Only one import may run at a time, so the lock is held until it has ended.
    pub async fn import(&self, orders: Vec<Order>) -> Result<(), Error> {
        let _guard = self.importing.lock().await;
        self.store.import(orders).await
    }

    /// Tells the customer that the order is stored.
    pub async fn place(&self, order: Order) -> Result<String, Error> {
        self.store.save(&order).await?;
        Ok(format!("Order {} is stored", order.id))
    }

    /// The caller waits for the report before it shuts down.
    pub fn close_day(&self) -> JoinHandle<Result<(), Error>> {
        let store = self.store.clone();
        tokio::spawn(async move { store.write_day_report().await })
    }

    pub async fn save_with_retry(&self, order: &Order) -> Result<(), Error> {
        if self.store.save(order).await.is_err() {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        self.store.save(order).await
    }
}

/// Another task reads the frames, so nothing is lost when the clock is faster.
pub async fn serve(mut frames: mpsc::Receiver<Vec<u8>>, mut tick: Interval) {
    loop {
        tokio::select! {
            frame = frames.recv() => match frame {
                Some(frame) => handle(&frame),
                None => return,
            },
            _ = tick.tick() => tracing::info!("still here"),
        }
    }
}

fn handle(frame: &[u8]) {
    tracing::debug!(size = frame.len(), "frame");
}

/// The header comes from the client.
pub fn page_size(header: &str) -> Option<usize> {
    header.parse().ok()
}

/// Writes the length in front of the body.
pub fn encode(body: &[u8]) -> Result<Vec<u8>, Error> {
    let length = u16::try_from(body.len()).map_err(|_| Error::TooLong)?;
    Ok([&length.to_be_bytes(), body].concat())
}

/// Both numbers come from the client.
pub fn part(buffer: &[u8], offset: usize, length: usize) -> Option<&[u8]> {
    buffer.get(offset..offset.checked_add(length)?)
}

/// The title is written by customers.
pub fn short_title(title: &str) -> String {
    title.chars().take(80).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_body_has_its_length_in_front() {
        assert_eq!(encode(b"ab").unwrap(), [0, 2, b'a', b'b']);
    }
}
