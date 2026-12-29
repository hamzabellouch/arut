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
use mio::event::{Event, Source};
use mio::{Events, Interest, Poll, Token};
use slab::Slab;
use std::io;
use std::rc::Rc;
use std::time::Duration;

const TAG: &str = "Selector";

pub trait EventHandler {
    fn on_ready(&self, selector: &mut Selector, event: &Event);
}

impl<F> EventHandler for F
where
    F: Fn(&mut Selector, &Event),
{
    fn on_ready(&self, selector: &mut Selector, event: &Event) {
        self(selector, event);
    }
}

pub struct Selector {
    poll: Poll,
    handlers: Slab<Rc<dyn EventHandler>>,
    // tokens to be removed after all the current poll events are executed
    tokens_to_remove: Vec<Token>,
}

impl Selector {
    pub fn create() -> io::Result<Self> {
        Ok(Self {
            poll: Poll::new()?,
            handlers: Slab::with_capacity(1024),
            tokens_to_remove: Vec::new(),
        })
    }

    pub fn register<S, H>(
        &mut self,
        handle: &mut S,
        handler: H,
        interest: Interest,
    ) -> io::Result<Token>
    where
        S: Source + ?Sized,
        H: EventHandler + 'static,
    {
        let token = Token(self.handlers.insert(Rc::new(handler)));
        if let Err(err) = self.poll.registry().register(handle, token, interest) {
            // remove the token we just added
            self.handlers.remove(token.0);
            Err(err)
        } else {
            Ok(token)
        }
    }

    pub fn reregister<S>(
        &mut self,
        handle: &mut S,
        token: Token,
        interest: Interest,
    ) -> io::Result<()>
    where
        S: Source + ?Sized,
    {
        self.poll.registry().reregister(handle, token, interest)
    }

    /// Temporarily stop receiving events for `handle` without removing its handler token.
    pub fn suspend<S>(&mut self, handle: &mut S) -> io::Result<()>
    where
        S: Source + ?Sized,
    {
        self.poll.registry().deregister(handle)
    }

    /// Re-register a previously suspended `handle` using its existing `token`.
    pub fn resume<S>(
        &mut self,
        handle: &mut S,
        token: Token,
        interest: Interest,
    ) -> io::Result<()>
    where
        S: Source + ?Sized,
    {
        self.poll.registry().register(handle, token, interest)
    }

    pub fn deregister<S>(&mut self, handle: &mut S, token: Token) -> io::Result<()>
    where
        S: Source + ?Sized,
    {
        self.poll.registry().deregister(handle)?;
        // remove them before next poll()
        self.tokens_to_remove.push(token);
        Ok(())
    }

    pub fn forget_token(&mut self, token: Token) {
        self.tokens_to_remove.push(token);
    }

    fn clean_removed_tokens(&mut self) {
        for &token in &self.tokens_to_remove {
            if self.handlers.contains(token.0) {
                self.handlers.remove(token.0);
            }
        }
        self.tokens_to_remove.clear();
    }

    pub fn poll(&mut self, events: &mut Events, timeout: Option<Duration>) -> io::Result<()> {
        self.poll.poll(events, timeout)
    }

    pub fn run_handlers(&mut self, events: &Events) {
        for event in events {
            debug!(target: TAG, "event={:?}", event);
            let handler = match self.handlers.get(event.token().0) {
                Some(h) => h.clone(),
                None => continue,
            };
            handler.on_ready(self, event);
        }

        // remove the tokens marked as removed
        self.clean_removed_tokens();
    }
}
