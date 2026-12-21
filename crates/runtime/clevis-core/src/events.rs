use clevis_manifest::{is_path_within, normalize_path};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct EventBus {
    inner: Mutex<EventBusInner>,
    notify: Condvar,
    next_id: AtomicU64,
    max_queue: usize,
}

struct EventBusInner {
    subscribers: HashMap<u64, Subscriber>,
    dropped: u64,
    published: u64,
}

struct Subscriber {
    owner_id: String,
    generation_id: Option<u64>,
    pattern: String,
    queue: VecDeque<Vec<u8>>,
    closed: bool,
}

impl EventBus {
    pub fn new(max_queue: usize) -> Self {
        Self {
            inner: Mutex::new(EventBusInner {
                subscribers: HashMap::new(),
                dropped: 0,
                published: 0,
            }),
            notify: Condvar::new(),
            next_id: AtomicU64::new(1),
            max_queue: max_queue.max(1),
        }
    }

    pub fn subscribe(
        &self,
        owner_id: impl Into<String>,
        generation_id: Option<u64>,
        pattern: &str,
    ) -> Option<u64> {
        let pattern = normalize_path(pattern)?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.subscribers.insert(
            id,
            Subscriber {
                owner_id: owner_id.into(),
                generation_id,
                pattern,
                queue: VecDeque::new(),
                closed: false,
            },
        );
        Some(id)
    }

    pub fn owner_of(&self, id: u64) -> Option<(String, Option<u64>)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .subscribers
            .get(&id)
            .map(|sub| (sub.owner_id.clone(), sub.generation_id))
    }

    pub fn publish(&self, topic: &str, payload: &[u8]) -> usize {
        let Some(topic) = normalize_path(topic) else {
            return 0;
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.published = inner.published.saturating_add(1);
        let mut delivered = 0;
        let mut dropped = 0u64;
        for subscriber in inner.subscribers.values_mut() {
            if subscriber.closed || !topic_matches(&subscriber.pattern, &topic) {
                continue;
            }
            if subscriber.queue.len() >= self.max_queue {
                subscriber.queue.pop_front();
                dropped = dropped.saturating_add(1);
            }
            subscriber.queue.push_back(payload.to_vec());
            delivered += 1;
        }
        inner.dropped = inner.dropped.saturating_add(dropped);
        drop(inner);
        if delivered > 0 {
            self.notify.notify_all();
        }
        delivered
    }

    /// Waits for the front event without removing it. This lets the host
    /// grow the response buffer and retry without losing an event.
    pub fn peek(&self, id: u64, timeout: Duration) -> Option<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let subscriber = inner.subscribers.get_mut(&id)?;
            if subscriber.closed {
                return None;
            }
            if let Some(value) = subscriber.queue.front() {
                return Some(value.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let remaining = deadline.saturating_duration_since(now);
            let (guard, _) = self
                .notify
                .wait_timeout(inner, remaining)
                .unwrap_or_else(|e| e.into_inner());
            inner = guard;
        }
    }

    pub fn pop(&self, id: u64) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.subscribers.get_mut(&id)?.queue.pop_front()
    }

    pub fn poll(&self, id: u64, timeout: Duration) -> Option<Vec<u8>> {
        self.peek(id, timeout)?;
        self.pop(id)
    }

    pub fn unsubscribe(&self, id: u64) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let removed = inner.subscribers.remove(&id).is_some();
        drop(inner);
        if removed {
            self.notify.notify_all();
        }
        removed
    }

    pub fn unsubscribe_generation(&self, generation_id: u64) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let before = inner.subscribers.len();
        inner
            .subscribers
            .retain(|_, sub| sub.generation_id != Some(generation_id));
        let removed = before - inner.subscribers.len();
        drop(inner);
        if removed > 0 {
            self.notify.notify_all();
        }
        removed
    }

    pub fn stats(&self) -> EventBusStats {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        EventBusStats {
            subscribers: inner.subscribers.len(),
            queued: inner.subscribers.values().map(|sub| sub.queue.len()).sum(),
            dropped: inner.dropped,
            published: inner.published,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventBusStats {
    pub subscribers: usize,
    pub queued: usize,
    pub dropped: u64,
    pub published: u64,
}

pub fn topic_matches(pattern: &str, topic: &str) -> bool {
    let Some(pattern) = normalize_path(pattern) else {
        return false;
    };
    let Some(topic) = normalize_path(topic) else {
        return false;
    };
    if pattern.ends_with("/**") {
        let base = &pattern[..pattern.len() - 3];
        return is_path_within(if base.is_empty() { "/" } else { base }, &topic);
    }
    let pattern_parts: Vec<&str> = pattern.split('/').filter(|part| !part.is_empty()).collect();
    let topic_parts: Vec<&str> = topic.split('/').filter(|part| !part.is_empty()).collect();
    let mut index = 0;
    while index < pattern_parts.len() {
        match pattern_parts[index] {
            "**" => return true,
            "*" => {
                if index >= topic_parts.len() {
                    return false;
                }
            }
            exact => {
                if topic_parts.get(index).copied() != Some(exact) {
                    return false;
                }
            }
        }
        index += 1;
    }
    index == topic_parts.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_patterns_respect_segments() {
        assert!(topic_matches("/books/**", "/books/a/b"));
        assert!(topic_matches("/books/**", "/books"));
        assert!(!topic_matches("/books/**", "/bookshelf"));
        assert!(topic_matches("/books/*/changed", "/books/42/changed"));
        assert!(!topic_matches("/books/*/changed", "/books/42/other"));
        assert!(topic_matches("/books/changed", "/books/changed"));
    }

    #[test]
    fn publish_poll_and_generation_cleanup() {
        let bus = EventBus::new(2);
        let sub = bus.subscribe("plugin-a", Some(7), "/books/**").unwrap();
        assert_eq!(bus.owner_of(sub), Some(("plugin-a".into(), Some(7))));
        assert_eq!(bus.publish("/books/changed", b"one"), 1);
        assert_eq!(bus.publish("/books/changed", b"two"), 1);
        assert_eq!(bus.publish("/books/changed", b"three"), 1);
        assert!(bus.stats().dropped >= 1);
        assert_eq!(
            bus.poll(sub, Duration::from_millis(10)),
            Some(b"two".to_vec())
        );
        assert_eq!(
            bus.poll(sub, Duration::from_millis(10)),
            Some(b"three".to_vec())
        );
        assert_eq!(bus.poll(sub, Duration::from_millis(5)), None);
        assert_eq!(bus.unsubscribe_generation(7), 1);
        assert!(bus.owner_of(sub).is_none());
    }
}
