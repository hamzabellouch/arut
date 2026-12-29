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

import java.nio.ByteBuffer;

public class IPv4Packet {

    private static final String TAG = IPv4Packet.class.getSimpleName();

    private static final int MIN_TCP_HEADER_LENGTH = 20;
    private static final int MIN_UDP_HEADER_LENGTH = 8;
    private static final int TCP_DATA_OFFSET_POS = 12;
    private static final int TCP_DATA_OFFSET_MASK = 0xf000;
    private static final int TCP_DATA_OFFSET_SHIFT = 10;

    @SuppressWarnings("checkstyle:MagicNumber")
    public static final int MAX_PACKET_LENGTH = 1 << 16; // packet length is stored on 16 bits

    private final ByteBuffer raw;
    private final IPv4Header ipv4Header;
    private final TransportHeader transportHeader;

    public IPv4Packet(ByteBuffer raw) {
        this.raw = raw;
        raw.rewind();

        if (Log.isVerboseEnabled()) {
            Log.v(TAG, "IPv4Packet: " + Binary.buildPacketString(raw));
        }

        ipv4Header = new IPv4Header(raw.duplicate());
        if (!ipv4Header.isSupported()) {
            Log.d(TAG, "Unsupported IPv4 headers");
            transportHeader = null;
            return;
        }
        if (ipv4Header.getTotalLength() > raw.limit()) {
            Log.w(TAG, "Truncated IPv4 packet");
            transportHeader = null;
            return;
        }
        raw.limit(ipv4Header.getTotalLength());
        int transportLen = raw.limit() - ipv4Header.getHeaderLength();
        IPv4Header.Protocol protocol = ipv4Header.getProtocol();
        if (protocol == IPv4Header.Protocol.TCP) {
            if (transportLen < MIN_TCP_HEADER_LENGTH) {
                Log.w(TAG, "Truncated TCP header (" + transportLen + " bytes)");
                transportHeader = null;
                return;
            }
            int dataOffsetBytes = (raw.getShort(ipv4Header.getHeaderLength() + TCP_DATA_OFFSET_POS)
                    & TCP_DATA_OFFSET_MASK) >>> TCP_DATA_OFFSET_SHIFT;
            if (dataOffsetBytes < MIN_TCP_HEADER_LENGTH || dataOffsetBytes > transportLen) {
                Log.w(TAG, "Malformed TCP header length (" + dataOffsetBytes + " bytes)");
                transportHeader = null;
                return;
            }
        } else if (protocol == IPv4Header.Protocol.UDP && transportLen < MIN_UDP_HEADER_LENGTH) {
            Log.w(TAG, "Truncated UDP header (" + transportLen + " bytes)");
            transportHeader = null;
            return;
        }
        transportHeader = createTransportHeader();
    }

    public boolean isValid() {
        return transportHeader != null;
    }

    private TransportHeader createTransportHeader() {
        IPv4Header.Protocol protocol = ipv4Header.getProtocol();
        switch (protocol) {
            case UDP:
                return new UDPHeader(getRawTransport());
            case TCP:
                return new TCPHeader(getRawTransport());
            default:
                throw new AssertionError("Should be unreachable if ipv4Header.isSupported()");
        }
    }

    private ByteBuffer getRawTransport() {
        raw.position(ipv4Header.getHeaderLength());
        return raw.slice();
    }

    public IPv4Header getIpv4Header() {
        return ipv4Header;
    }

    public TransportHeader getTransportHeader() {
        return transportHeader;
    }

    public void swapSourceAndDestination() {
        ipv4Header.swapSourceAndDestination();
        transportHeader.swapSourceAndDestination();
    }

    public ByteBuffer getRaw() {
        raw.rewind();
        return raw.duplicate();
    }

    public int getRawLength() {
        return raw.limit();
    }

    public ByteBuffer getPayload() {
        int headersLength = ipv4Header.getHeaderLength() + transportHeader.getHeaderLength();
        raw.position(headersLength);
        return raw.slice();
    }

    public int getPayloadLength() {
        return raw.limit() - ipv4Header.getHeaderLength() - transportHeader.getHeaderLength();
    }

    public void computeChecksums() {
        ipv4Header.computeChecksum();
        transportHeader.computeChecksum(ipv4Header, getPayload());
    }
}

