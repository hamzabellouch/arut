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

package com.tkno.arut.relay;

import java.io.IOException;
import java.nio.channels.Selector;
import java.util.ArrayList;
import java.util.List;

public class Router {

    private static final String TAG = Router.class.getSimpleName();

    private final Client client;
    private final Selector selector;
    private final RelayStats stats;

    // there are typically only few connections per client, HashMap would be less efficient
    private final List<Connection> connections = new ArrayList<>();

    public Router(Client client, Selector selector) {
        this(client, selector, new RelayStats(0));
    }

    public Router(Client client, Selector selector, RelayStats stats) {
        this.client = client;
        this.selector = selector;
        this.stats = stats;
    }

    public void sendToNetwork(IPv4Packet packet) {
        if (!packet.isValid()) {
            IPv4Header header = packet.getIpv4Header();
            if (header != null && !header.isMalformed() && !header.isSupported()) {
                Log.d(TAG, "Ignoring unsupported packet (version=" + header.getVersion()
                        + ", protocol=" + header.getRawProtocol() + ")");
            } else {
                Log.w(TAG, "Dropping invalid packet");
            }
            if (Log.isVerboseEnabled()) {
                Log.v(TAG, Binary.buildPacketString(packet.getRaw()));
            }
            return;
        }
        try {
            Connection connection = getConnection(packet.getIpv4Header(), packet.getTransportHeader());
            if (connection != null) {
                connection.sendToNetwork(packet);
            }
        } catch (IOException e) {
            Log.e(TAG, "Cannot create connection, dropping packet", e);
        }
    }

    private Connection getConnection(IPv4Header ipv4Header, TransportHeader transportHeader) throws IOException {
        ConnectionId id = ConnectionId.from(ipv4Header, transportHeader);
        Connection connection = find(id);
        if (connection == null) {
            connection = createConnection(id, ipv4Header, transportHeader);
            if (connection != null) {
                connections.add(connection);
            }
        }
        return connection;
    }

    private Connection createConnection(ConnectionId id, IPv4Header ipv4Header, TransportHeader transportHeader) throws IOException {
        IPv4Header.Protocol protocol = id.getProtocol();
        if (protocol == IPv4Header.Protocol.UDP) {
            return new UDPConnection(id, client, selector, ipv4Header, (UDPHeader) transportHeader, stats);
        }
        if (protocol == IPv4Header.Protocol.TCP) {
            TCPHeader tcpHeader = (TCPHeader) transportHeader;
            if (!tcpHeader.isSyn()) {
                Log.d(TAG, id + " Ignoring stray non-SYN TCP packet (flags=" + tcpHeader.getFlags() + ")");
                sendStatelessRst(ipv4Header, tcpHeader);
                return null;
            }
            return new TCPConnection(id, client, selector, ipv4Header, tcpHeader, stats);
        }
        throw new UnsupportedOperationException("Unsupported protocol: " + protocol);
    }

    private void sendStatelessRst(IPv4Header ipv4Header, TCPHeader tcpHeader) {
        if (tcpHeader.isRst()) {
            return;
        }
        TCPHeader shrinkedTcpHeader = tcpHeader.copy();
        shrinkedTcpHeader.shrinkOptions();
        Packetizer packetizer = new Packetizer(ipv4Header, shrinkedTcpHeader);
        packetizer.getResponseIPv4Header().swapSourceAndDestination();
        TCPHeader rstHeader = (TCPHeader) packetizer.getResponseTransportHeader();
        rstHeader.swapSourceAndDestination();
        rstHeader.setSequenceNumber(tcpHeader.getAcknowledgementNumber());
        rstHeader.setAcknowledgementNumber(0);
        rstHeader.setFlags(TCPHeader.FLAG_RST);
        IPv4Packet rstPacket = packetizer.packetizeEmptyPayload();
        client.sendToClient(rstPacket);
    }

    private Connection find(ConnectionId id) {
        for (Connection connection : connections) {
            if (id.equals(connection.getId())) {
                return connection;
            }
        }
        return null;
    }

    public void clear() {
        for (Connection connection : connections) {
            connection.disconnect();
        }
        connections.clear();
    }

    public void remove(Connection connection) {
        if (!connections.remove(connection)) {
            throw new AssertionError("Removed a connection unknown from the router");
        }
    }

    public void cleanExpiredConnections() {
        for (int i = connections.size() - 1; i >= 0; --i) {
            Connection connection = connections.get(i);
            if (connection.isExpired()) {
                Log.d(TAG, "Remove expired connection: " + connection.getId());
                connection.disconnect();
                connections.remove(i);
            }
        }
    }
}

