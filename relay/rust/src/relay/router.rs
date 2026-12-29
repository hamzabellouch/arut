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
use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use super::binary;
use super::client::{Client, ClientChannel};
use super::connection::{Connection, ConnectionId, ConnectionKey};
use super::ipv4_header::Protocol;
use super::ipv4_packet::Ipv4Packet;
use super::packetizer::Packetizer;
use super::selector::Selector;
use super::stats::RelayStats;
use super::tcp_connection::TcpConnection;
use super::tcp_header;
use super::transport_header::{TransportHeader, TransportHeaderMut};
use super::udp_connection::UdpConnection;

const TAG: &str = "Router";

pub struct Router {
    client: Weak<RefCell<Client>>,
    connections: HashMap<ConnectionKey, Rc<RefCell<dyn Connection>>>,
    stats: Arc<RelayStats>,
}

impl Router {
    pub fn new(stats: Arc<RelayStats>) -> Self {
        Self {
            client: Weak::new(),
            connections: HashMap::new(),
            stats,
        }
    }

    // expose client initialization after construction to break cyclic initialization dependencies
    pub fn set_client(&mut self, client: Weak<RefCell<Client>>) {
        self.client = client;
    }

    pub fn send_to_network(
        &mut self,
        selector: &mut Selector,
        client_channel: &mut ClientChannel<'_>,
        ipv4_packet: &Ipv4Packet<'_>,
    ) {
        if ipv4_packet.is_valid() {
            match self.connection(selector, client_channel, ipv4_packet) {
                Ok(Some(key)) => {
                    let closed = if let Some(connection_ref) = self.connections.get(&key) {
                        let mut connection = connection_ref.borrow_mut();
                        connection.send_to_network(selector, client_channel, ipv4_packet);
                        if connection.is_closed() {
                            debug!(
                                target: TAG,
                                "Removing connection from router: {}",
                                connection.id()
                            );
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if closed {
                        // the connection is closed, remove it
                        self.connections.remove(&key);
                    }
                }
                Ok(None) => (),
                Err(err) => error!(target: TAG, "Cannot create route, dropping packet: {}", err),
            }
        } else {
            let proto = ipv4_packet.headers_data().0.protocol();
            if matches!(proto, Protocol::Tcp | Protocol::Udp) {
                warn!(target: TAG, "Dropping invalid {:?} packet", proto);
            } else {
                debug!(target: TAG, "Ignoring unsupported IPv4 protocol: {:?}", proto);
            }
            if log_enabled!(target: TAG, Level::Trace) {
                trace!(
                    target: TAG,
                    "{}",
                    binary::build_packet_string(ipv4_packet.raw())
                );
            }
        }
    }

    fn connection(
        &mut self,
        selector: &mut Selector,
        client_channel: &mut ClientChannel<'_>,
        ipv4_packet: &Ipv4Packet<'_>,
    ) -> io::Result<Option<ConnectionKey>> {
        let (ipv4_header_data, transport_header_data) = ipv4_packet.headers_data();
        let transport_header_data = transport_header_data.expect("No transport");
        let key = ConnectionKey::from_headers(ipv4_header_data, transport_header_data);
        if self.connections.contains_key(&key) {
            return Ok(Some(key));
        }
        let id = ConnectionId::from_key(key);
        if let Some(connection) = Self::create_connection(
            selector,
            client_channel,
            id,
            self.client.clone(),
            self.stats.clone(),
            ipv4_packet,
        )? {
            self.connections.insert(key, connection);
            Ok(Some(key))
        } else {
            Ok(None)
        }
    }

    fn send_stateless_rst(
        selector: &mut Selector,
        client_channel: &mut ClientChannel<'_>,
        ipv4_packet: &Ipv4Packet<'_>,
    ) {
        let (ipv4_header, transport_header) = ipv4_packet.headers();
        if let Some(TransportHeader::Tcp(tcp_header)) = transport_header {
            if tcp_header.is_rst() {
                return;
            }
            let mut shrinked_tcp_header_raw = [0u8; 20];
            shrinked_tcp_header_raw.copy_from_slice(&tcp_header.raw()[..20]);
            let mut shrinked_tcp_header_data = tcp_header.data().clone();
            {
                let mut shrinked_tcp_header =
                    shrinked_tcp_header_data.bind_mut(&mut shrinked_tcp_header_raw);
                shrinked_tcp_header.shrink_options();
            }
            let shrinked_transport_header: TransportHeader = shrinked_tcp_header_data
                .bind(&shrinked_tcp_header_raw)
                .into();
            let mut packetizer = Packetizer::new(&ipv4_header, &shrinked_transport_header);
            if let TransportHeaderMut::Tcp(mut rst_header) = packetizer.transport_header_mut() {
                rst_header.set_sequence_number(tcp_header.acknowledgement_number());
                rst_header.set_acknowledgement_number(0);
                rst_header.set_flags(tcp_header::FLAG_RST);
                rst_header.set_window(0);
            }
            let rst_packet = packetizer.packetize_empty_payload();
            if let Err(err) = client_channel.send_to_client(selector, &rst_packet) {
                warn!(target: TAG, "Cannot send stateless RST to client: {}", err);
            }
        }
    }

    fn create_connection(
        selector: &mut Selector,
        client_channel: &mut ClientChannel<'_>,
        id: ConnectionId,
        client: Weak<RefCell<Client>>,
        stats: Arc<RelayStats>,
        ipv4_packet: &Ipv4Packet<'_>,
    ) -> io::Result<Option<Rc<RefCell<dyn Connection>>>> {
        let (ipv4_header, transport_header) = ipv4_packet.headers();
        let transport_header = transport_header.expect("No transport");
        match id.protocol() {
            Protocol::Tcp => {
                if let TransportHeader::Tcp(ref tcp_header) = transport_header {
                    if !tcp_header.is_syn() {
                        debug!(
                            target: TAG,
                            "{} Ignoring stray non-SYN TCP packet (flags={})",
                            id,
                            tcp_header.flags()
                        );
                        Self::send_stateless_rst(selector, client_channel, ipv4_packet);
                        return Ok(None);
                    }
                }
                Ok(Some(TcpConnection::create(
                    selector,
                    id,
                    client,
                    stats,
                    ipv4_header,
                    transport_header,
                )?))
            }
            Protocol::Udp => Ok(Some(UdpConnection::create(
                selector,
                id,
                client,
                stats,
                ipv4_header,
                transport_header,
            )?)),
            p => Err(io::Error::new(
                io::ErrorKind::Other,
                format!("Unsupported protocol: {:?}", p),
            )),
        }
    }

    pub fn remove(&mut self, connection: &dyn Connection) {
        let key = connection.id().key();
        if self.connections.remove(&key).is_some() {
            debug!(
                target: TAG,
                "Self-removing connection from router: {}",
                connection.id()
            );
        } else {
            warn!(
                target: TAG,
                "Tried to remove an unknown connection: {}",
                connection.id()
            );
        }
    }

    pub fn clear(&mut self, selector: &mut Selector) {
        for connection in self.connections.values() {
            connection.borrow_mut().close(selector);
        }
        self.connections.clear();
    }

    pub fn clean_expired_connections(&mut self, selector: &mut Selector) {
        self.connections.retain(|_, connection_ref| {
            let mut connection = connection_ref.borrow_mut();
            if connection.is_expired() {
                debug!(
                    target: TAG,
                    "Removing expired connection from router: {}",
                    connection.id()
                );
                connection.close(selector);
                false
            } else {
                true
            }
        });
    }
}
