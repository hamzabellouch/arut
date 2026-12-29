/*
 * Copyright (C) 2017 Tkno
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

use log::*;
use mio::Events;
use std::cell::RefCell;
use std::cmp::min;
use std::io;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::selector::Selector;
use super::stats::RelayStats;
use super::tunnel_server::TunnelServer;
use super::udp_connection::IDLE_TIMEOUT_SECONDS;

const TAG: &str = "Relay";
const CLEANING_INTERVAL_SECONDS: u64 = 60;
const STATS_TICK_INTERVAL: Duration = Duration::from_millis(250);

pub struct Relay {
    port: u16,
    stats: Arc<RelayStats>,
}

impl Relay {
    pub fn new(port: u16, stats: Arc<RelayStats>) -> Self {
        Self { port, stats }
    }

    pub fn run<F>(&self, on_tick: Option<F>) -> io::Result<()>
    where
        F: FnMut(&RelayStats),
    {
        let mut selector = Selector::create().unwrap();
        let tunnel_server = TunnelServer::create(self.port, self.stats.clone(), &mut selector)?;
        info!(target: TAG, "Relay server started");
        self.poll_loop(&mut selector, &tunnel_server, on_tick)
    }

    fn poll_loop<F>(
        &self,
        selector: &mut Selector,
        tunnel_server: &Rc<RefCell<TunnelServer>>,
        mut on_tick: Option<F>,
    ) -> io::Result<()>
    where
        F: FnMut(&RelayStats),
    {
        let mut events = Events::with_capacity(1024);
        // no connection may expire before the UDP idle timeout delay
        let mut next_cleaning_deadline = Instant::now() + Duration::from_secs(IDLE_TIMEOUT_SECONDS);
        let mut next_stats_tick = Instant::now();
        if let Some(ref mut cb) = on_tick {
            cb(&self.stats);
            next_stats_tick = Instant::now() + STATS_TICK_INTERVAL;
        }
        loop {
            retry_on_intr!({
                let now = Instant::now();
                let cleaning_rem = next_cleaning_deadline.saturating_duration_since(now);
                let timeout = if on_tick.is_some() {
                    let tick_rem = next_stats_tick.saturating_duration_since(now);
                    Some(min(cleaning_rem, tick_rem))
                } else {
                    Some(cleaning_rem)
                };
                selector.poll(&mut events, timeout)
            })?;

            let now = Instant::now();
            if now >= next_cleaning_deadline {
                tunnel_server.borrow_mut().clean_up(selector);
                next_cleaning_deadline = now + Duration::from_secs(CLEANING_INTERVAL_SECONDS);
            } else if events.is_empty() {
                if let Some(ref mut cb) = on_tick {
                    if now >= next_stats_tick {
                        cb(&self.stats);
                        next_stats_tick = now + STATS_TICK_INTERVAL;
                    }
                } else {
                    debug!(
                        target: TAG,
                        "Spurious wakeup: poll() returned without any event"
                    );
                }
                continue;
            }

            selector.run_handlers(&events);

            if let Some(ref mut cb) = on_tick {
                let after = Instant::now();
                if after >= next_stats_tick {
                    cb(&self.stats);
                    next_stats_tick = after + STATS_TICK_INTERVAL;
                }
            }
        }
    }
}
