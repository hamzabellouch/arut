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
use rand::random;
use std::cell::RefCell;
use std::cmp;
use std::io;
use std::net::Shutdown;
use std::num::Wrapping;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use super::binary;
use super::client::{Client, ClientChannel};
use super::connection::{Connection, ConnectionId};
use super::ipv4_header::Ipv4Header;
use super::ipv4_packet::{Ipv4Packet, MAX_PACKET_LENGTH};
use super::packet_source::PacketSource;
use super::packetizer::Packetizer;
use super::selector::Selector;
use super::stats::RelayStats;
use super::stream_buffer::StreamBuffer;
use super::tcp_header::{self, TcpHeader, TcpHeaderData, TcpHeaderMut};
use super::transport_header::{TransportHeader, TransportHeaderMut};

const TAG: &str = "TcpConnection";

// same value as ArutService.MTU in the client
const MTU: u16 = 0x4000;
// 20 bytes for IP headers, 20 bytes for TCP headers
const MAX_PAYLOAD_LENGTH: u16 = MTU - 20 - 20;
// Matches client_to_network buffer capacity (4 * 65536 = 256 KiB): 65535 << 2 = 262140
const RELAY_WINDOW_SCALE: u8 = 2;

pub struct TcpConnection {
    self_weak: Weak<RefCell<TcpConnection>>,
    id: ConnectionId,
    client: Weak<RefCell<Client>>,
    stream: TcpStream,
    interests: Option<Interest>,
    token: Token,
    client_to_network: StreamBuffer,
    network_to_client: Packetizer,
    pending_packet_for_client: Option<(Box<[u8]>, u16)>,
    closed: bool,
    tcb: Tcb,
    stats: Arc<RelayStats>,
}

// Transport Control Block
struct Tcb {
    state: TcpState,
    syn_sequence_number: u32,
    sequence_number: Wrapping<u32>,
    acknowledgement_number: Wrapping<u32>,
    their_acknowledgement_number: u32,
    fin_sequence_number: Option<u32>,
    fin_received: bool,
    client_window: u32,
    client_window_scale: Option<u8>,
    window_scaling_enabled: bool,
}

// See RFC793: <https://tools.ietf.org/html/rfc793#page-23>
#[derive(Debug, PartialEq, Eq)]
enum TcpState {
    Init,
    SynSent,
    SynReceived,
    Established,
    CloseWait,
    LastAck,
    Closing,
    FinWait1,
    FinWait2,
}

impl TcpState {
    fn is_connected(&self) -> bool {
        self != &TcpState::Init && self != &TcpState::SynSent && self != &TcpState::SynReceived
    }

    fn is_closed(&self) -> bool {
        self == &TcpState::FinWait1
            || self == &TcpState::FinWait2
            || self == &TcpState::Closing
            || self == &TcpState::LastAck
    }
}

impl Tcb {
    fn new() -> Self {
        Self {
            state: TcpState::Init,
            syn_sequence_number: 0,
            sequence_number: Wrapping(0),
            acknowledgement_number: Wrapping(0),
            their_acknowledgement_number: 0,
            fin_sequence_number: None,
            fin_received: false,
            client_window: 0,
            client_window_scale: None,
            window_scaling_enabled: false,
        }
    }

    fn remaining_client_window(&self) -> u32 {
        let wrapped_remaining = Wrapping(self.their_acknowledgement_number)
            + Wrapping(self.client_window)
            - self.sequence_number;
        let remaining = wrapped_remaining.0;
        if remaining <= self.client_window {
            remaining
        } else {
            0
        }
    }

    fn advertised_window(&self, remaining_rx: usize) -> u16 {
        let scaled = if self.window_scaling_enabled {
            remaining_rx >> RELAY_WINDOW_SCALE
        } else {
            remaining_rx
        };
        scaled.min(usize::from(u16::MAX)) as u16
    }

    fn numbers(&self) -> String {
        format!(
            "(seq={}, ack={})",
            self.sequence_number, self.acknowledgement_number
        )
    }
}

impl TcpConnection {
    #[allow(clippy::needless_pass_by_value)] // semantically, headers are consumed
    pub fn create(
        selector: &mut Selector,
        id: ConnectionId,
        client: Weak<RefCell<Client>>,
        stats: Arc<RelayStats>,
        ipv4_header: Ipv4Header,
        transport_header: TransportHeader,
    ) -> io::Result<Rc<RefCell<Self>>> {
        cx_debug!(target: TAG, id, "Open");
        let stream = Self::create_stream(&id)?;

        let tcp_header = Self::tcp_header_of_transport(transport_header);

        // shrink the TCP options to pass a minimal refrence header to the packetizer
        let mut shrinked_tcp_header_raw = [0u8; 20];
        shrinked_tcp_header_raw.copy_from_slice(&tcp_header.raw()[..20]);
        let mut shrinked_tcp_header_data = tcp_header.data().clone();
        {
            let mut shrinked_tcp_header =
                shrinked_tcp_header_data.bind_mut(&mut shrinked_tcp_header_raw);
            shrinked_tcp_header.shrink_options();
            assert_eq!(20, shrinked_tcp_header.header_length());
        }

        let shrinked_transport_header = shrinked_tcp_header_data
            .bind(&shrinked_tcp_header_raw)
            .into();

        let packetizer = Packetizer::new(&ipv4_header, &shrinked_transport_header);

        // interests will be updated as the handshake progresses
        let interests = Interest::WRITABLE;
        let rc = Rc::new(RefCell::new(Self {
            self_weak: Weak::new(),
            id,
            client,
            stream,
            interests: Some(interests),
            token: Token(0), // default value, will be set afterwards
            client_to_network: StreamBuffer::new(4 * MAX_PACKET_LENGTH),
            network_to_client: packetizer,
            pending_packet_for_client: None,
            closed: false,
            tcb: Tcb::new(),
            stats: stats.clone(),
        }));

        {
            let mut self_ref = rc.borrow_mut();

            // keep a shared reference to this
            self_ref.self_weak = Rc::downgrade(&rc);

            let rc2 = rc.clone();
            // must annotate selector type: https://stackoverflow.com/a/44004103/1987178
            let handler = move |selector: &mut Selector, event: &Event| {
                rc2.borrow_mut().on_ready(selector, event)
            };
            let token = selector.register(&mut self_ref.stream, handler, interests)?;
            self_ref.token = token;
        }
        stats.inc_tcp();
        Ok(rc)
    }

    fn create_stream(id: &ConnectionId) -> io::Result<TcpStream> {
        let stream = TcpStream::connect(id.rewritten_destination().into())?;
        let _ = stream.set_nodelay(true);
        Ok(stream)
    }

    fn remove_from_router(&self) {
        // route is embedded in router which is embedded in client: the client necessarily exists
        if let Some(client_rc) = self.client.upgrade() {
            let mut client = client_rc.borrow_mut();
            client.router().remove(self);
        }
    }

    fn on_ready(&mut self, selector: &mut Selector, event: &Event) {
        match self.process(selector, event) {
            Ok(_) => (),
            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => {
                cx_debug!(target: TAG, self.id, "Spurious event, ignoring")
            }
            Err(err) => {
                cx_error!(target: TAG, self.id, "Unhandled TCP error: {}", err);
                if !self.closed {
                    self.close(selector);
                    self.remove_from_router();
                }
            }
        }
    }
    // return Err(err) with err.kind() == io::ErrorKind::WouldBlock on spurious event
    fn process(&mut self, selector: &mut Selector, event: &Event) -> io::Result<()> {
        if !self.closed {
            if event.is_error() && !event.is_readable() && !event.is_writable() {
                cx_debug!(target: TAG, self.id, "received error event = {:?}", event);
                self.close(selector);
            } else {
                if event.is_writable() {
                    if self.tcb.state == TcpState::SynSent {
                        // writable is first triggered when the stream is connected
                        self.process_connect(selector);
                    } else {
                        match self.process_send(selector) {
                            Ok(_) => (),
                            Err(ref err) if err.kind() == io::ErrorKind::WouldBlock => (),
                            Err(err) => return Err(err),
                        }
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
            if self.closed {
                // on_ready is not called from the router, so the connection must remove itself
                self.remove_from_router();
            }
        }
        Ok(())
    }

    // return Err(err) with err.kind() == io::ErrorKind::WouldBlock on spurious event
    fn process_send(&mut self, selector: &mut Selector) -> io::Result<()> {
        // Edge-triggered drain loop: flush all buffered bytes until empty or WouldBlock.
        while self.may_write() && !self.closed {
            match self.client_to_network.write_to(&mut self.stream) {
                Ok(w) => {
                    if w != 0 {
                        self.tcb.acknowledgement_number += Wrapping(w as u32);

                        if self.tcb.fin_received && self.client_to_network.is_empty() {
                            if let Some(client_rc) = self.client.upgrade() {
                                let mut client = client_rc.borrow_mut();
                                cx_debug!(
                                    target: TAG,
                                    self.id,
                                    "No more pending data, process the pending FIN"
                                );
                                self.do_handle_fin(selector, &mut client.channel());
                            }
                            return Ok(());
                        }
                    } else {
                        self.close(selector);
                        return Ok(());
                    }
                }
                Err(err) => {
                    if err.kind() == io::ErrorKind::WouldBlock {
                        // Send one cumulative ACK for any bytes written so far before returning
                        if self.tcb.state.is_connected() {
                            self.send_empty_packet_to_client(selector, tcp_header::FLAG_ACK);
                        }
                        return Err(err);
                    }
                    if err.kind() == io::ErrorKind::ConnectionReset {
                        cx_debug!(
                            target: TAG,
                            self.id,
                            "Connection reset by peer on write: {}",
                            err
                        );
                    } else {
                        cx_error!(
                            target: TAG,
                            self.id,
                            "Cannot write: [{:?}] {}",
                            err.kind(),
                            err
                        );
                    }
                    self.send_empty_packet_to_client(selector, tcp_header::FLAG_RST);
                    self.close(selector);
                    return Ok(());
                }
            }
        }
        if !self.closed && self.tcb.state.is_connected() {
            cx_debug!(
                target: TAG,
                self.id,
                "Sending ACK {} to client",
                self.tcb.numbers()
            );
            self.send_empty_packet_to_client(selector, tcp_header::FLAG_ACK);
        }
        Ok(())
    }

    // return Err(err) with err.kind() == io::ErrorKind::WouldBlock on spurious event
    fn process_receive(&mut self, selector: &mut Selector) -> io::Result<()> {
        // Edge-triggered drain loop: read until WouldBlock, EOF, window==0, or client buffer full.
        while self.may_read() && !self.closed {
            let remaining_client_window = self.tcb.remaining_client_window();
            let max_payload_length =
                Some(cmp::min(remaining_client_window, u32::from(MAX_PAYLOAD_LENGTH)) as usize);
            Self::update_headers(
                &mut self.network_to_client,
                &self.tcb,
                tcp_header::FLAG_ACK | tcp_header::FLAG_PSH,
                self.client_to_network.remaining(),
            );
            match self
                .network_to_client
                .packetize_read(&mut self.stream, max_payload_length)
            {
                Ok(Some(ipv4_packet)) => {
                    let payload_len = ipv4_packet.payload().map_or(0, <[u8]>::len);
                    match Self::send_to_client(&self.client, selector, &ipv4_packet) {
                        Ok(_) => {
                            cx_debug!(
                                target: TAG,
                                self.id,
                                "Packet ({} bytes) sent to client {}",
                                payload_len,
                                self.tcb.numbers()
                            );
                            self.tcb.sequence_number += Wrapping(payload_len as u32);
                        }
                        Err(_) => {
                            // Snapshot the full serialized packet so later ACK/FIN/RST responses
                            // reusing self.network_to_client cannot corrupt it.
                            let snapshot = ipv4_packet.raw().to_vec().into_boxed_slice();
                            self.pending_packet_for_client = Some((snapshot, payload_len as u16));
                            if let Some(client_rc) = self.client.upgrade() {
                                let mut client = client_rc.borrow_mut();
                                if let Some(self_rc) = self.self_weak.upgrade() {
                                    client.register_pending_packet_source(self_rc);
                                }
                            }
                            break;
                        }
                    };
                }
                Ok(None) => {
                    self.eof(selector);
                    break;
                }
                Err(err) => {
                    if err.kind() == io::ErrorKind::WouldBlock {
                        return Err(err);
                    }
                    if err.kind() == io::ErrorKind::ConnectionReset {
                        cx_debug!(
                            target: TAG,
                            self.id,
                            "Connection reset by peer on read: {}",
                            err
                        );
                    } else {
                        cx_error!(
                            target: TAG,
                            self.id,
                            "Cannot read: [{:?}] {}",
                            err.kind(),
                            err
                        );
                    }
                    self.send_empty_packet_to_client(selector, tcp_header::FLAG_RST);
                    self.close(selector);
                    break;
                }
            }
        }
        Ok(())
    }

    fn process_connect(&mut self, selector: &mut Selector) {
        assert_eq!(self.tcb.state, TcpState::SynSent);
        if let Ok(Some(err)) = self.stream.take_error() {
            cx_debug!(target: TAG, self.id, "Connect failed: {}", err);
            self.send_empty_packet_to_client(selector, tcp_header::FLAG_RST);
            self.close(selector);
            return;
        }
        self.tcb.state = TcpState::SynReceived;
        cx_debug!(target: TAG, self.id, "State = {:?}", self.tcb.state);
        if self.tcb.client_window_scale.is_some() {
            self.tcb.window_scaling_enabled = true;
            self.send_syn_ack_with_window_scale(selector);
        } else {
            self.send_empty_packet_to_client(selector, tcp_header::FLAG_SYN | tcp_header::FLAG_ACK);
        }
        self.tcb.sequence_number += Wrapping(1); // SYN counts for 1 byte
    }

    fn send_syn_ack_with_window_scale(&mut self, selector: &mut Selector) {
        Self::update_headers(
            &mut self.network_to_client,
            &self.tcb,
            tcp_header::FLAG_SYN | tcp_header::FLAG_ACK,
            self.client_to_network.remaining(),
        );
        let mut raw = [0u8; 44];
        {
            let base = self.network_to_client.packetize_empty_payload();
            let base_raw = base.raw();
            raw[..40].copy_from_slice(&base_raw[..40]);
        }
        // RFC 7323 Window Scale option (kind=3, len=3, shift=RELAY_WINDOW_SCALE) + NOP padding
        raw[40] = tcp_header::OPT_WINDOW_SCALE;
        raw[41] = 3;
        raw[42] = RELAY_WINDOW_SCALE;
        raw[43] = tcp_header::OPT_NOP;
        // IPv4 total_length = 44
        raw[2] = 0;
        raw[3] = 44;
        // TCP data_offset = 6 (24 bytes), flags = SYN | ACK
        raw[32] = 6 << 4;
        raw[33] = (tcp_header::FLAG_SYN | tcp_header::FLAG_ACK) as u8;
        // Advertised SYN window is always unscaled per RFC 7323
        let syn_window = self.client_to_network.remaining().min(usize::from(u16::MAX)) as u16;
        raw[34] = (syn_window >> 8) as u8;
        raw[35] = (syn_window & 0xFF) as u8;
        if let Some(mut packet) = Ipv4Packet::parse(&mut raw) {
            packet.compute_checksums();
            if let Some(client_rc) = self.client.upgrade() {
                let mut client = client_rc.borrow_mut();
                if let Err(err) = client.send_raw_to_client(selector, packet.raw()) {
                    cx_warn!(
                        target: TAG,
                        self.id,
                        "Cannot send SYN-ACK to client: {}",
                        err
                    );
                }
            }
        }
    }

    fn send_to_client(
        client: &Weak<RefCell<Client>>,
        selector: &mut Selector,
        ipv4_packet: &Ipv4Packet,
    ) -> io::Result<()> {
        let client_rc = client.upgrade().expect("Expected client not found");
        let mut client = client_rc.borrow_mut();
        client.send_to_client(selector, &ipv4_packet)
    }

    /// Borrow self.client and send empty packet to it
    ///
    /// To be used if called by on_ready() (so the client is not borrowed yet).
    fn send_empty_packet_to_client(&mut self, selector: &mut Selector, flags: u16) {
        let client_rc = self.client.upgrade().expect("Expected client not found");
        let mut client = client_rc.borrow_mut();
        self.reply_empty_packet_to_client(selector, &mut client.channel(), flags)
    }

    /// Send empty packet to the client channel (that already borrows the client)
    ///
    /// To be used if called by send_to_network() (called by the client, so it is already
    /// borrowed).
    fn reply_empty_packet_to_client(
        &mut self,
        selector: &mut Selector,
        client_channel: &mut ClientChannel,
        flags: u16,
    ) {
        let ipv4_packet = Self::create_empty_response_packet(
            &self.id,
            &mut self.network_to_client,
            &self.tcb,
            flags,
            self.client_to_network.remaining(),
        );
        if let Err(err) = client_channel.send_to_client(selector, &ipv4_packet) {
            // losing such an empty packet will not break the TCP connection
            cx_warn!(
                target: TAG,
                self.id,
                "Cannot send packet to client: {}",
                err
            );
        }
    }

    fn eof(&mut self, selector: &mut Selector) {
        self.send_empty_packet_to_client(selector, tcp_header::FLAG_FIN | tcp_header::FLAG_ACK);
        self.tcb.fin_sequence_number = Some(self.tcb.sequence_number.0);
        self.tcb.sequence_number += Wrapping(1); // FIN counts for 1 byte
        self.tcb.state = if self.tcb.state == TcpState::CloseWait {
            TcpState::LastAck
        } else {
            TcpState::FinWait1
        };
        cx_debug!(target: TAG, self.id, "State = {:?}", self.tcb.state);
    }

    #[inline]
    fn tcp_header_of_transport(transport_header: TransportHeader) -> TcpHeader {
        if let TransportHeader::Tcp(tcp_header) = transport_header {
            tcp_header
        } else {
            panic!("Not a TCP header");
        }
    }

    #[inline]
    fn tcp_header_of_transport_mut(transport_header: TransportHeaderMut) -> TcpHeaderMut {
        if let TransportHeaderMut::Tcp(tcp_header) = transport_header {
            tcp_header
        } else {
            panic!("Not a TCP header");
        }
    }

    #[inline]
    fn tcp_header_of_packet<'a>(ipv4_packet: &'a Ipv4Packet) -> TcpHeader<'a> {
        if let Some(TransportHeader::Tcp(tcp_header)) = ipv4_packet.transport_header() {
            tcp_header
        } else {
            panic!("Not a TCP packet");
        }
    }

    fn update_headers(packetizer: &mut Packetizer, tcb: &Tcb, flags: u16, remaining_rx: usize) {
        let mut tcp_header = Self::tcp_header_of_transport_mut(packetizer.transport_header_mut());
        tcp_header.set_sequence_number(tcb.sequence_number.0);
        tcp_header.set_acknowledgement_number(tcb.acknowledgement_number.0);
        tcp_header.set_flags(flags);
        tcp_header.set_window(tcb.advertised_window(remaining_rx));
    }

    fn handle_packet(
        &mut self,
        selector: &mut Selector,
        client_channel: &mut ClientChannel,
        ipv4_packet: &Ipv4Packet,
    ) {
        let tcp_header = Self::tcp_header_of_packet(ipv4_packet);
        if self.tcb.state == TcpState::Init {
            self.handle_first_packet(selector, client_channel, ipv4_packet);
            return;
        }

        if tcp_header.is_syn() {
            self.handle_duplicate_syn(selector, client_channel, ipv4_packet);
            return;
        }

        let expected_packet =
            (self.tcb.acknowledgement_number + Wrapping(self.client_to_network.size() as u32)).0;
        if tcp_header.sequence_number() != expected_packet {
            // Accept RST aborting a pending SYN (seq == ISN) or racing with SYN-ACK (seq == expected - 1, ack == 0).
            if tcp_header.is_rst()
                && ((self.tcb.state == TcpState::SynSent
                    && tcp_header.sequence_number() == self.tcb.syn_sequence_number)
                    || (tcp_header.sequence_number() == expected_packet.wrapping_sub(1)
                        && tcp_header.acknowledgement_number() == 0))
            {
                cx_debug!(
                    target: TAG,
                    self.id,
                    "Received RST {} during handshake/teardown, closing",
                    tcp_header.sequence_number()
                );
                self.close(selector);
                return;
            }
            // RFC 1122 TCP keep-alive probe: seq == expected - 1, ACK only, empty payload.
            let is_keep_alive = tcp_header.sequence_number() == expected_packet.wrapping_sub(1)
                && tcp_header.is_ack()
                && !tcp_header.is_syn()
                && !tcp_header.is_fin()
                && !tcp_header.is_rst()
                && ipv4_packet.payload().map_or(true, <[u8]>::is_empty);
            if is_keep_alive {
                cx_debug!(
                    target: TAG,
                    self.id,
                    "Ignoring TCP keep-alive probe {}",
                    tcp_header.sequence_number()
                );
            } else {
                // ignore packet already received or out-of-order, retransmission is already
                // managed by both sides
                cx_warn!(
                    target: TAG,
                    self.id,
                    "Ignoring packet {} (acking {}); expecting {}; flags={}",
                    tcp_header.sequence_number(),
                    tcp_header.acknowledgement_number(),
                    expected_packet,
                    tcp_header.flags()
                );
            }
            return;
        }

        self.tcb.client_window = if self.tcb.window_scaling_enabled {
            u32::from(tcp_header.window()) << self.tcb.client_window_scale.unwrap_or(0)
        } else {
            u32::from(tcp_header.window())
        };
        self.tcb.their_acknowledgement_number = tcp_header.acknowledgement_number();

        cx_debug!(
            target: TAG,
            self.id,
            "Receiving expected packet {} (flags={})",
            tcp_header.sequence_number(),
            tcp_header.flags()
        );

        if tcp_header.is_rst() {
            self.close(selector);
            return;
        }

        if tcp_header.is_ack() {
            cx_debug!(
                target: TAG,
                self.id,
                "Client acked {}",
                tcp_header.acknowledgement_number()
            );

            if !self.handle_ack(selector, client_channel, ipv4_packet) {
                // Buffer full: payload was not accepted, do not advance FIN past missing bytes.
                return;
            }
        }

        if tcp_header.is_fin() {
            self.handle_fin(selector, client_channel);
        }

        if let Some(fin_sequence_number) = self.tcb.fin_sequence_number {
            if tcp_header.acknowledgement_number() == fin_sequence_number.wrapping_add(1) {
                cx_debug!(target: TAG, self.id, "Received ACK of FIN");
                self.handle_fin_ack(selector);
            }
        }
    }

    fn handle_first_packet(
        &mut self,
        selector: &mut Selector,
        client_channel: &mut ClientChannel,
        ipv4_packet: &Ipv4Packet,
    ) {
        cx_debug!(target: TAG, self.id, "handle_first_packet()");
        let tcp_header = Self::tcp_header_of_packet(ipv4_packet);
        if tcp_header.is_syn() {
            let their_sequence_number = tcp_header.sequence_number();
            self.tcb.acknowledgement_number = Wrapping(their_sequence_number) + Wrapping(1);
            self.tcb.syn_sequence_number = their_sequence_number;

            self.tcb.sequence_number = Wrapping(random::<u32>());
            cx_debug!(
                target: TAG,
                self.id,
                "Initialized seq={}; ack={}",
                self.tcb.sequence_number,
                self.tcb.acknowledgement_number
            );
            self.tcb.client_window = u32::from(tcp_header.window());
            self.tcb.client_window_scale =
                TcpHeaderData::parse_window_scale(tcp_header.raw(), tcp_header.header_length());
            self.tcb.state = TcpState::SynSent;
            cx_debug!(target: TAG, self.id, "State = {:?}", self.tcb.state);
        } else {
            cx_warn!(
                target: TAG,
                self.id,
                "Unexpected first packet {}; acking {}; flags={}",
                tcp_header.sequence_number(),
                tcp_header.acknowledgement_number(),
                tcp_header.flags()
            );
            // make a RST in the window client
            self.tcb.sequence_number = Wrapping(tcp_header.acknowledgement_number());
            self.reply_empty_packet_to_client(selector, client_channel, tcp_header::FLAG_RST);
            self.close(selector);
        }
    }

    fn handle_duplicate_syn(
        &mut self,
        selector: &mut Selector,
        client_channel: &mut ClientChannel,
        ipv4_packet: &Ipv4Packet,
    ) {
        let tcp_header = Self::tcp_header_of_packet(ipv4_packet);
        let their_sequence_number = tcp_header.sequence_number();
        if self.tcb.state == TcpState::SynSent {
            // the connection is not established yet, we can accept this packet as if it were the
            // first SYN
            self.tcb.syn_sequence_number = their_sequence_number;
            self.tcb.acknowledgement_number = Wrapping(their_sequence_number) + Wrapping(1);
        } else if their_sequence_number != self.tcb.syn_sequence_number {
            // duplicate SYN with different sequence number
            self.reply_empty_packet_to_client(selector, client_channel, tcp_header::FLAG_RST);
            self.close(selector);
        }
    }

    fn handle_fin(&mut self, selector: &mut Selector, client_channel: &mut ClientChannel) {
        cx_debug!(
            target: TAG,
            self.id,
            "Received a FIN from the client {}",
            self.tcb.numbers()
        );

        self.tcb.fin_received = true;
        if self.client_to_network.is_empty() {
            cx_debug!(
                target: TAG,
                self.id,
                "No pending data, process the FIN immediately"
            );
            self.do_handle_fin(selector, client_channel);
        }
        // otherwise, the FIN will be processed once client_to_network is empty
    }

    fn do_handle_fin(&mut self, selector: &mut Selector, client_channel: &mut ClientChannel) {
        self.tcb.acknowledgement_number += Wrapping(1); // received FIN counts for 1 byte

        // Propagate half-close (EOF) to the remote host while allowing server replies to finish.
        let _ = self.stream.shutdown(Shutdown::Write);

        if self.tcb.state == TcpState::Established {
            self.reply_empty_packet_to_client(selector, client_channel, tcp_header::FLAG_ACK);
            self.tcb.state = TcpState::CloseWait;
            cx_debug!(target: TAG, self.id, "State = {:?}", self.tcb.state);
        } else if self.tcb.state == TcpState::FinWait1 {
            self.reply_empty_packet_to_client(selector, client_channel, tcp_header::FLAG_ACK);
            self.tcb.state = TcpState::Closing;
            cx_debug!(target: TAG, self.id, "State = {:?}", self.tcb.state);
        } else if self.tcb.state == TcpState::FinWait2 {
            self.reply_empty_packet_to_client(selector, client_channel, tcp_header::FLAG_ACK);
            self.close(selector);
        } else {
            cx_warn!(
                target: TAG,
                self.id,
                "Received FIN was state was {:?}",
                self.tcb.state
            );
        }
    }

    fn handle_fin_ack(&mut self, selector: &mut Selector) {
        if self.tcb.state == TcpState::LastAck || self.tcb.state == TcpState::Closing {
            self.close(selector);
        } else if self.tcb.state == TcpState::FinWait1 {
            self.tcb.state = TcpState::FinWait2;
            cx_debug!(target: TAG, self.id, "State = {:?}", self.tcb.state);
        } else if self.tcb.state != TcpState::FinWait2 {
            cx_warn!(
                target: TAG,
                self.id,
                "Received FIN ACK while state was {:?}",
                self.tcb.state
            );
        }
    }

    fn handle_ack(
        &mut self,
        _selector: &mut Selector,
        _client_channel: &mut ClientChannel,
        ipv4_packet: &Ipv4Packet,
    ) -> bool {
        cx_debug!(target: TAG, self.id, "handle_ack()");
        if self.tcb.state == TcpState::SynReceived {
            self.tcb.state = TcpState::Established;
            cx_debug!(target: TAG, self.id, "State = {:?}", self.tcb.state);
            return true;
        }

        if log_enabled!(target: TAG, Level::Trace) {
            cx_trace!(
                target: TAG,
                self.id,
                "{}",
                binary::build_packet_string(ipv4_packet.raw())
            );
        }

        let payload = ipv4_packet.payload().expect("No payload");
        if payload.is_empty() {
            // no data to transmit
            return true;
        }

        if self.client_to_network.remaining() < payload.len() {
            cx_warn!(target: TAG, self.id, "Not enough space, dropping packet");
            return false;
        }

        self.client_to_network.read_from(payload);
        // data will be ACKed once written to the network socket
        true
    }

    fn create_empty_response_packet<'a>(
        id: &ConnectionId,
        packetizer: &'a mut Packetizer,
        tcb: &Tcb,
        flags: u16,
        remaining_rx: usize,
    ) -> Ipv4Packet<'a> {
        Self::update_headers(packetizer, tcb, flags, remaining_rx);
        cx_debug!(
            target: TAG,
            id,
            "Forging empty response (flags={}) {}",
            flags,
            tcb.numbers()
        );
        if (flags & tcp_header::FLAG_ACK) != 0 {
            cx_debug!(target: TAG, id, "Acking {}", tcb.numbers());
        }
        let ipv4_packet = packetizer.packetize_empty_payload();
        if log_enabled!(target: TAG, Level::Trace) {
            cx_trace!(
                target: TAG,
                id,
                "{}",
                binary::build_packet_string(ipv4_packet.raw())
            );
        }
        ipv4_packet
    }

    fn update_interests(&mut self, selector: &mut Selector) {
        if self.closed {
            return;
        }
        let next: Option<Interest> = if self.tcb.state == TcpState::SynSent {
            // waiting for connectable
            Some(Interest::WRITABLE)
        } else {
            match (self.may_read(), self.may_write()) {
                (true, true) => Some(Interest::READABLE | Interest::WRITABLE),
                (true, false) => Some(Interest::READABLE),
                (false, true) => Some(Interest::WRITABLE),
                (false, false) => None,
            }
        };
        cx_debug!(target: TAG, self.id, "interests: {:?}", next);
        if self.interests != next {
            let res = match (self.interests, next) {
                (None, Some(interest)) => selector.resume(&mut self.stream, self.token, interest),
                (Some(_), Some(interest)) => {
                    selector.reregister(&mut self.stream, self.token, interest)
                }
                (Some(_), None) => selector.suspend(&mut self.stream),
                (None, None) => Ok(()),
            };
            self.interests = next;
            if let Err(err) = res {
                cx_warn!(target: TAG, self.id, "Cannot update TCP poll interest: {}", err);
                self.close(selector);
            }
        }
    }

    fn may_read(&self) -> bool {
        if !self.tcb.state.is_connected() || self.tcb.state.is_closed() {
            return false;
        }
        if self.pending_packet_for_client.is_some() {
            // a packet is already pending
            return false;
        }
        self.tcb.remaining_client_window() > 0
    }

    fn may_write(&self) -> bool {
        !self.client_to_network.is_empty()
    }
}

impl Connection for TcpConnection {
    fn id(&self) -> &ConnectionId {
        &self.id
    }

    fn send_to_network(
        &mut self,
        selector: &mut Selector,
        client_channel: &mut ClientChannel,
        ipv4_packet: &Ipv4Packet,
    ) {
        self.handle_packet(selector, client_channel, ipv4_packet);
        if !self.closed {
            self.update_interests(selector);
        }
    }

    fn close(&mut self, selector: &mut Selector) {
        if self.closed {
            return;
        }
        cx_debug!(target: TAG, self.id, "Close");
        self.closed = true;
        self.stats.dec_tcp();
        self.pending_packet_for_client = None;
        if self.interests.take().is_some() {
            if let Err(err) = selector.deregister(&mut self.stream, self.token) {
                cx_warn!(
                    target: TAG,
                    self.id,
                    "Fail to deregister TCP stream: {:?}",
                    err
                );
                selector.forget_token(self.token);
            }
        } else {
            // Already suspended from poll; just release the handler token.
            selector.forget_token(self.token);
        }
        // socket will be closed by RAII
    }

    fn is_expired(&self) -> bool {
        // no external timeout expiration
        false
    }

    fn is_closed(&self) -> bool {
        self.closed
    }
}

impl PacketSource for TcpConnection {
    fn get(&mut self) -> Option<&[u8]> {
        if self.closed {
            return None;
        }
        self.pending_packet_for_client
            .as_ref()
            .map(|(data, _)| &data[..])
    }

    fn next(&mut self, selector: &mut Selector) {
        if self.closed {
            self.pending_packet_for_client = None;
            return;
        }
        let (_, len) = self
            .pending_packet_for_client
            .take()
            .expect("next() called on empty packet source");
        cx_debug!(
            target: TAG,
            self.id,
            "Deferred packet ({} bytes) sent to client {}",
            len,
            self.tcb.numbers()
        );
        self.tcb.sequence_number += Wrapping(u32::from(len));
        self.update_interests(selector);
    }
}
