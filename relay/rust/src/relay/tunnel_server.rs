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
use mio::event::Event;
use mio::net::TcpListener;
use mio::Interest;
use std::cell::RefCell;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::ptr;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use super::client::Client;
use super::selector::Selector;
use super::stats::RelayStats;

const TAG: &str = "TunnelServer";

pub struct TunnelServer {
    self_weak: Weak<RefCell<TunnelServer>>,
    clients: Vec<Rc<RefCell<Client>>>,
    tcp_listener: TcpListener,
    next_client_id: u32,
    stats: Arc<RelayStats>,
}

impl TunnelServer {
    pub fn create(
        port: u16,
        stats: Arc<RelayStats>,
        selector: &mut Selector,
    ) -> io::Result<Rc<RefCell<Self>>> {
        let tcp_listener = Self::start_socket(port)?;
        let rc = Rc::new(RefCell::new(Self {
            self_weak: Weak::new(),
            clients: Vec::new(),
            tcp_listener,
            next_client_id: 0,
            stats,
        }));

        // keep a shared reference to this
        rc.borrow_mut().self_weak = Rc::downgrade(&rc);

        let rc2 = rc.clone();
        // must annotate selector type: https://stackoverflow.com/a/44004103/1987178
        let handler =
            move |selector: &mut Selector, event: &Event| rc2.borrow_mut().on_ready(selector, event);
        selector.register(&mut rc.borrow_mut().tcp_listener, handler, Interest::READABLE)?;
        Ok(rc)
    }

    fn start_socket(port: u16) -> io::Result<TcpListener> {
        let localhost = Ipv4Addr::new(127, 0, 0, 1).into();
        let addr = SocketAddr::new(localhost, port);
        TcpListener::bind(addr)
    }

    fn on_ready(&mut self, selector: &mut Selector, _: &Event) {
        loop {
            match self.accept_client(selector) {
                Ok(_) => debug!(target: TAG, "New client accepted"),
                Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => {
                    break;
                }
                Err(err) => {
                    error!(target: TAG, "Cannot accept client: {}", err);
                    break;
                }
            }
        }
    }

    fn accept_client(&mut self, selector: &mut Selector) -> io::Result<()> {
        let (stream, _) = self.tcp_listener.accept()?;
        let client_id = self.next_client_id;
        self.next_client_id += 1;
        let weak = self.self_weak.clone();
        let on_client_closed = Box::new(move |client: &Client| {
            if let Some(rc) = weak.upgrade() {
                let mut tunnel_server = rc.borrow_mut();
                tunnel_server.remove_client(client);
            } else {
                warn!(
                    target: TAG,
                    "on_client_closed called but no tunnel_server available"
                );
            }
        });
        let client = Client::create(
            client_id,
            selector,
            stream,
            on_client_closed,
            self.stats.clone(),
        )?;
        self.clients.push(client);
        self.stats.client_connected();
        info!(target: TAG, "Client #{} connected", client_id);
        Ok(())
    }

    fn remove_client(&mut self, client: &Client) {
        self.stats.client_disconnected();
        info!(target: TAG, "Client #{} disconnected", client.id());
        let index = self
            .clients
            .iter()
            .position(|item| {
                // compare pointers to find the client to remove
                ptr::eq(client, item.as_ptr())
            })
            .expect("Trying to remove an unknown client");
        self.clients.swap_remove(index);
    }

    pub fn clean_up(&mut self, selector: &mut Selector) {
        for client in &self.clients {
            client.borrow_mut().clean_expired_connections(selector);
        }
    }
}
