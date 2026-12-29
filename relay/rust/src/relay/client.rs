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
use mio::net::TcpStream;
use mio::{Interest, Token};
use std::cell::RefCell;
use std::io::{self, Write};
use std::mem;
use std::net::Shutdown;
use std::rc::Rc;
use std::sync::Arc;

use super::binary;
use super::close_listener::CloseListener;
use super::ipv4_packet::{Ipv4Packet, MAX_PACKET_LENGTH};
use super::ipv4_packet_buffer::Ipv4PacketBuffer;
use super::packet_source::PacketSource;
use super::router::Router;
use super::selector::Selector;
use super::stats::RelayStats;
use super::stream_buffer::StreamBuffer;

const TAG: &str = "Client";

pub struct Client {
    id: u32,
    stream: TcpStream,
    interests: Interest,
    token: Token,
    client_to_network: Ipv4PacketBuffer,
    network_to_client: StreamBuffer,
    router: Router,
    close_listener: Box<dyn CloseListener<Client>>,
    closed: bool,
    pending_packet_sources: Vec<Rc<RefCell<dyn PacketSource>>>,
    // number of remaining bytes of "id" to send to the client before relaying any data
    pending_id_bytes: usize,
    stats: Arc<RelayStats>,
}

/// Channel for connections to send back data immediately to the client
pub struct ClientChannel<'a> {
    network_to_client: &'a mut StreamBuffer,
    stream: &'a mut TcpStream,
    token: Token,
    interests: &'a mut Interest,
    stats: &'a RelayStats,
}

impl<'a> ClientChannel<'a> {
    fn new(
        network_to_client: &'a mut StreamBuffer,
        stream: &'a mut TcpStream,
        token: Token,
        interests: &'a mut Interest,
        stats: &'a RelayStats,
    ) -> Self {
        Self {
            network_to_client,
            stream,
            token,
            interests,
            stats,
        }
    }

    // Functionally equivalent to Client::send_to_client(), except that it does not require to
    // mutably borrow the whole client.
    pub fn send_to_client(
        &mut self,
        selector: &mut Selector,
        ipv4_packet: &Ipv4Packet,
    ) -> io::Result<()> {
        if ipv4_packet.length() as usize <= self.network_to_client.remaining() {
            self.network_to_client.read_from(ipv4_packet.raw());
            self.stats.add_download_packet();
            self.update_interests(selector);
            Ok(())
        } else {
            warn!(target: TAG, "Client buffer full");
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Client buffer full",
            ))
        }
    }

    fn update_interests(&mut self, selector: &mut Selector) {
        let ready = if self.network_to_client.is_empty() {
            Interest::READABLE
        } else {
            Interest::READABLE | Interest::WRITABLE
        };
        if *self.interests != ready {
            // interests must be changed
            *self.interests = ready;
            if let Err(err) = selector.reregister(self.stream, self.token, ready) {
                warn!(target: TAG, "Cannot reregister client on poll: {}", err);
            }
        }
    }
}

impl Client {
    pub fn create(
        id: u32,
        selector: &mut Selector,
        stream: TcpStream,
        close_listener: Box<dyn CloseListener<Client>>,
        stats: Arc<RelayStats>,
    ) -> io::Result<Rc<RefCell<Self>>> {
        let _ = stream.set_nodelay(true);
        // on start, we are interested only in writing (we must first send the client id)
        let interests = Interest::WRITABLE;
        let rc = Rc::new(RefCell::new(Self {
            id,
            stream,
            interests,
            token: Token(0), // default value, will be set afterwards
            client_to_network: Ipv4PacketBuffer::new(),
            network_to_client: StreamBuffer::new(16 * MAX_PACKET_LENGTH),
            router: Router::new(stats.clone()),
            closed: false,
            close_listener,
            pending_packet_sources: Vec::new(),
            pending_id_bytes: 4,
            stats,
        }));

        {
            let mut self_ref = rc.borrow_mut();
            // set client as router owner
            self_ref.router.set_client(Rc::downgrade(&rc));

            let rc2 = rc.clone();
            // must annotate selector type: https://stackoverflow.com/a/44004103/1987178
            let handler = move |selector: &mut Selector, event: &Event| {
                rc2.borrow_mut().on_ready(selector, event)
            };
            let token = selector.register(&mut self_ref.stream, handler, interests)?;
            self_ref.token = token;
        }
        Ok(rc)
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn router(&mut self) -> &mut Router {
        &mut self.router
    }

    pub fn channel(&mut self) -> ClientChannel<'_> {
        ClientChannel::new(
            &mut self.network_to_client,
            &mut self.stream,
            self.token,
            &mut self.interests,
            &self.stats,
        )
    }

    fn close(&mut self, selector: &mut Selector) {
        self.closed = true;
        if let Err(err) = selector.deregister(&mut self.stream, self.token) {
            warn!(target: TAG, "Fail to deregister client stream: {:?}", err);
            selector.forget_token(self.token);
        }
        // shutdown only (there is no close), the socket will be closed on drop
        if self.stream.shutdown(Shutdown::Both).is_err() {
            warn!(target: TAG, "Cannot shutdown client socket");
        }
        self.pending_packet_sources.clear();
        self.router.clear(selector);
        self.close_listener.on_closed(self);
    }

    fn on_ready(&mut self, selector: &mut Selector, event: &Event) {
        match self.process(selector, event) {
            Ok(_) => (),
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => {
                debug!(target: TAG, "Spurious event, ignoring")
            }
            Err(err) => {
                error!(target: TAG, "Unhandled client error: {}", err);
                if !self.closed {
                    self.close(selector);
                }
            }
        }
    }

    // return Err(err) with err.kind() == io::ErrorKind::WouldBlock on spurious event
    fn process(&mut self, selector: &mut Selector, event: &Event) -> io::Result<()> {
        if !self.closed {
            if event.is_writable() {
                match self.process_send(selector) {
                    Ok(_) => (),
                    Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => (),
                    Err(err) => return Err(err),
                }
            }
            if !self.closed && event.is_readable() {
                match self.process_receive(selector) {
                    Ok(_) => (),
                    Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => (),
                    Err(err) => return Err(err),
                }
            }
            if !self.closed {
                self.update_interests(selector);
            }
        }
        Ok(())
    }

    // return Err(err) with err.kind() == io::ErrorKind::WouldBlock on spurious event
    fn process_send(&mut self, selector: &mut Selector) -> io::Result<()> {
        while self.must_send_id() {
            match self.send_id() {
                Ok(0) => return Ok(()),
                Ok(_) => {
                    if self.pending_id_bytes == 0 {
                        debug!(target: TAG, "Client id #{} sent to client", self.id);
                    }
                }
                Err(err) => {
                    if err.kind() == io::ErrorKind::WouldBlock {
                        // rethrow
                        return Err(err);
                    }
                    error!(target: TAG, "Cannot write client id #{}", self.id);
                    self.close(selector);
                    return Ok(());
                }
            }
        }

        // Edge-triggered drain loop: flush all buffered bytes and queued pending sources until
        // either empty or WouldBlock.
        loop {
            if !self.network_to_client.is_empty() {
                match self.write() {
                    Ok(0) => break,
                    Ok(_) => self.process_pending(selector),
                    Err(err) => {
                        if err.kind() == io::ErrorKind::WouldBlock {
                            return Err(err);
                        }
                        error!(target: TAG, "Cannot write: [{:?}] {}", err.kind(), err);
                        self.close(selector);
                        return Ok(());
                    }
                }
            } else if !self.pending_packet_sources.is_empty() {
                self.process_pending(selector);
                if self.network_to_client.is_empty() {
                    break;
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    // return Err(err) with err.kind() == io::ErrorKind::WouldBlock on spurious event
    fn process_receive(&mut self, selector: &mut Selector) -> io::Result<()> {
        // Edge-triggered drain loop: read until WouldBlock, EOF, or close.
        while !self.closed {
            match self.read() {
                Ok(true) => self.push_to_network(selector),
                Ok(false) => {
                    debug!(target: TAG, "EOF reached");
                    self.close(selector);
                    break;
                }
                Err(err) => {
                    if err.kind() == io::ErrorKind::WouldBlock {
                        return Err(err);
                    }
                    error!(target: TAG, "Cannot read: [{:?}] {}", err.kind(), err);
                    self.close(selector);
                    break;
                }
            }
        }
        Ok(())
    }

    pub fn send_to_client(
        &mut self,
        selector: &mut Selector,
        ipv4_packet: &Ipv4Packet,
    ) -> io::Result<()> {
        if ipv4_packet.length() as usize <= self.network_to_client.remaining() {
            self.network_to_client.read_from(ipv4_packet.raw());
            self.stats.add_download_packet();
            self.update_interests(selector);
            Ok(())
        } else {
            warn!(target: TAG, "Client buffer full");
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Client buffer full",
            ))
        }
    }

    pub fn send_raw_to_client(
        &mut self,
        selector: &mut Selector,
        raw_packet: &[u8],
    ) -> io::Result<()> {
        if raw_packet.len() <= self.network_to_client.remaining() {
            self.network_to_client.read_from(raw_packet);
            self.stats.add_download_packet();
            self.update_interests(selector);
            Ok(())
        } else {
            warn!(target: TAG, "Client buffer full");
            Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Client buffer full",
            ))
        }
    }

    pub fn register_pending_packet_source(&mut self, source: Rc<RefCell<dyn PacketSource>>) {
        self.pending_packet_sources.push(source);
    }

    fn send_id(&mut self) -> io::Result<usize> {
        assert!(self.must_send_id());
        let raw_id = binary::to_byte_array(self.id);
        let w = self.stream.write(&raw_id[4 - self.pending_id_bytes..])?;
        self.pending_id_bytes -= w;
        Ok(w)
    }

    fn update_interests(&mut self, selector: &mut Selector) {
        self.channel().update_interests(selector);
    }

    fn read(&mut self) -> io::Result<bool> {
        self.client_to_network.read_from(&mut self.stream)
    }

    fn write(&mut self) -> io::Result<usize> {
        let written = self.network_to_client.write_to(&mut self.stream)?;
        if written > 0 {
            self.stats.add_download_bytes(written as u64);
        }
        Ok(written)
    }

    fn push_to_network(&mut self, selector: &mut Selector) {
        while self.push_one_packet_to_network(selector) {
            self.client_to_network.next();
        }
    }

    fn push_one_packet_to_network(&mut self, selector: &mut Selector) -> bool {
        match self.client_to_network.as_ipv4_packet() {
            Some(ref packet) => {
                self.stats.add_upload_packet(u64::from(packet.length()));
                let mut client_channel = ClientChannel::new(
                    &mut self.network_to_client,
                    &mut self.stream,
                    self.token,
                    &mut self.interests,
                    &self.stats,
                );
                self.router
                    .send_to_network(selector, &mut client_channel, packet);
                true
            }
            None => false,
        }
    }

    fn process_pending(&mut self, selector: &mut Selector) {
        let mut vec = Vec::new();
        mem::swap(&mut self.pending_packet_sources, &mut vec);
        for pending in vec.into_iter() {
            let keep_pending = {
                let mut source = pending.borrow_mut();
                let result = {
                    match source.get() {
                        Some(raw_packet) => Some(self.send_raw_to_client(selector, raw_packet)),
                        None => None,
                    }
                };
                match result {
                    Some(Ok(_)) => {
                        source.next(selector);
                        false
                    }
                    Some(Err(ref err)) if err.kind() == io::ErrorKind::WouldBlock => true,
                    Some(Err(err)) => {
                        error!(target: TAG, "Cannot send pending packet to client: {}", err);
                        false
                    }
                    // source was closed or already cleared while pending
                    None => false,
                }
            };
            if keep_pending {
                // keep it pending
                self.pending_packet_sources.push(pending);
            }
        }
    }

    pub fn clean_expired_connections(&mut self, selector: &mut Selector) {
        self.router.clean_expired_connections(selector);
    }

    fn must_send_id(&self) -> bool {
        self.pending_id_bytes > 0
    }
}
