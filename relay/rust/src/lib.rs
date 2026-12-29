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

mod relay;
pub use crate::relay::byte_buffer;
pub use crate::relay::{RelayStats, StatsSnapshot, StatusPhase};

use crate::relay::Relay;
use std::io;
use std::sync::Arc;

pub fn relay(port: u16) -> io::Result<()> {
    Relay::new(port, Arc::new(RelayStats::new(port))).run::<fn(&RelayStats)>(None)
}

pub fn relay_with_stats<F>(port: u16, stats: Arc<RelayStats>, on_tick: Option<F>) -> io::Result<()>
where
    F: FnMut(&RelayStats),
{
    Relay::new(port, stats).run(on_tick)
}
