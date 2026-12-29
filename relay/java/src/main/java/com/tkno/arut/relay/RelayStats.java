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

import java.text.NumberFormat;
import java.util.Locale;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import java.util.concurrent.atomic.AtomicLong;
import java.util.concurrent.atomic.AtomicReference;

/**
 * Lock-free transfer and connection counters shared between the relay loop and status display.
 */
public class RelayStats {

    private static final double KILO = 1_000.0;
    private static final double MEGA = 1_000_000.0;
    private static final double GIGA = 1_000_000_000.0;
    private static final double TERA = 1_000_000_000_000.0;
    private static final double BITS_PER_BYTE = 8.0;
    private static final long SECS_PER_MINUTE = 60L;
    private static final long SECS_PER_HOUR = 3600L;
    private static final long NANOS_PER_SECOND = 1_000_000_000L;

    public enum StatusPhase {
        IDLE(0),
        CHECKING(1),
        INSTALLING(2),
        STARTING(3),
        RECONNECTING(4);

        private final int code;

        StatusPhase(int code) {
            this.code = code;
        }

        static StatusPhase fromCode(int code) {
            for (StatusPhase p : values()) {
                if (p.code == code) {
                    return p;
                }
            }
            return IDLE;
        }
    }

    private final int port;
    private final AtomicLong rxBytes = new AtomicLong();
    private final AtomicLong txBytes = new AtomicLong();
    private final AtomicLong rxPackets = new AtomicLong();
    private final AtomicLong txPackets = new AtomicLong();
    private final AtomicInteger tcpOpen = new AtomicInteger();
    private final AtomicInteger udpOpen = new AtomicInteger();
    private final AtomicInteger connectedClients = new AtomicInteger();
    private final AtomicBoolean everConnected = new AtomicBoolean();
    private final AtomicInteger phase = new AtomicInteger();
    private final AtomicReference<String> device = new AtomicReference<>();
    private final AtomicLong connectedSinceNanos = new AtomicLong();

    public static final class Snapshot {
        private final int port;
        private final long rxBytes;
        private final long txBytes;
        private final long rxPackets;
        private final long txPackets;
        private final int tcpOpen;
        private final int udpOpen;
        private final int connectedClients;
        private final boolean everConnected;
        private final StatusPhase phase;
        private final String device;
        private final long uptimeSecs;

        private Snapshot(Builder builder) {
            this.port = builder.port;
            this.rxBytes = builder.rxBytes;
            this.txBytes = builder.txBytes;
            this.rxPackets = builder.rxPackets;
            this.txPackets = builder.txPackets;
            this.tcpOpen = builder.tcpOpen;
            this.udpOpen = builder.udpOpen;
            this.connectedClients = builder.connectedClients;
            this.everConnected = builder.everConnected;
            this.phase = builder.phase != null ? builder.phase : StatusPhase.IDLE;
            this.device = builder.device;
            this.uptimeSecs = builder.uptimeSecs;
        }

        public int getPort() {
            return port;
        }

        public long getRxBytes() {
            return rxBytes;
        }

        public long getTxBytes() {
            return txBytes;
        }

        public long getRxPackets() {
            return rxPackets;
        }

        public long getTxPackets() {
            return txPackets;
        }

        public int getTcpOpen() {
            return tcpOpen;
        }

        public int getUdpOpen() {
            return udpOpen;
        }

        public int getConnectedClients() {
            return connectedClients;
        }

        public boolean isEverConnected() {
            return everConnected;
        }

        public StatusPhase getPhase() {
            return phase;
        }

        public String getDevice() {
            return device;
        }

        public long getUptimeSecs() {
            return uptimeSecs;
        }

        public static Builder builder() {
            return new Builder();
        }

        public static final class Builder {
            private int port;
            private long rxBytes;
            private long txBytes;
            private long rxPackets;
            private long txPackets;
            private int tcpOpen;
            private int udpOpen;
            private int connectedClients;
            private boolean everConnected;
            private StatusPhase phase = StatusPhase.IDLE;
            private String device;
            private long uptimeSecs;

            public Builder port(int value) {
                this.port = value;
                return this;
            }

            public Builder rxBytes(long value) {
                this.rxBytes = value;
                return this;
            }

            public Builder txBytes(long value) {
                this.txBytes = value;
                return this;
            }

            public Builder rxPackets(long value) {
                this.rxPackets = value;
                return this;
            }

            public Builder txPackets(long value) {
                this.txPackets = value;
                return this;
            }

            public Builder tcpOpen(int value) {
                this.tcpOpen = value;
                return this;
            }

            public Builder udpOpen(int value) {
                this.udpOpen = value;
                return this;
            }

            public Builder connectedClients(int value) {
                this.connectedClients = value;
                return this;
            }

            public Builder everConnected(boolean value) {
                this.everConnected = value;
                return this;
            }

            public Builder phase(StatusPhase value) {
                this.phase = value;
                return this;
            }

            public Builder device(String value) {
                this.device = value;
                return this;
            }

            public Builder uptimeSecs(long value) {
                this.uptimeSecs = value;
                return this;
            }

            public Snapshot build() {
                return new Snapshot(this);
            }
        }
    }

    public RelayStats(int port) {
        this.port = port;
    }

    public void addDownloadBytes(long bytes) {
        rxBytes.addAndGet(bytes);
    }

    public void addDownloadPacket() {
        rxPackets.incrementAndGet();
    }

    public void addUploadPacket(long bytes) {
        txBytes.addAndGet(bytes);
        txPackets.incrementAndGet();
    }

    public void incTcp() {
        tcpOpen.incrementAndGet();
    }

    public void decTcp() {
        tcpOpen.updateAndGet(v -> v > 0 ? v - 1 : 0);
    }

    public void incUdp() {
        udpOpen.incrementAndGet();
    }

    public void decUdp() {
        udpOpen.updateAndGet(v -> v > 0 ? v - 1 : 0);
    }

    public void clientConnected() {
        int prev = connectedClients.getAndIncrement();
        everConnected.set(true);
        phase.set(StatusPhase.IDLE.code);
        if (prev == 0) {
            connectedSinceNanos.set(System.nanoTime());
        }
    }

    public void clientDisconnected() {
        int prev = connectedClients.getAndUpdate(v -> v > 0 ? v - 1 : 0);
        if (prev <= 1) {
            connectedSinceNanos.set(0);
        }
    }

    public void setDevice(String serial) {
        device.set(serial);
    }

    public void setPhase(StatusPhase value) {
        phase.set(value.code);
    }

    public int getConnectedClients() {
        return connectedClients.get();
    }

    public Snapshot snapshot() {
        long since = connectedSinceNanos.get();
        long uptimeSecs = since > 0 ? Math.max(0L, (System.nanoTime() - since) / NANOS_PER_SECOND) : 0L;
        return Snapshot.builder()
                .port(port)
                .rxBytes(rxBytes.get())
                .txBytes(txBytes.get())
                .rxPackets(rxPackets.get())
                .txPackets(txPackets.get())
                .tcpOpen(tcpOpen.get())
                .udpOpen(udpOpen.get())
                .connectedClients(connectedClients.get())
                .everConnected(everConnected.get())
                .phase(StatusPhase.fromCode(phase.get()))
                .device(device.get())
                .uptimeSecs(uptimeSecs)
                .build();
    }

    public static String[] formatLines(String version, Snapshot current, double dlBps, double ulBps) {
        String dev = current.device != null ? current.device : "Waiting...";
        String line1 = String.format(Locale.US, "ARUT v%s", version);
        String line2 = String.format(Locale.US, "Device: %s", dev);

        String status;
        if (current.phase == StatusPhase.INSTALLING) {
            status = "Installing client";
        } else if (current.connectedClients == 1) {
            status = "Connected";
        } else if (current.connectedClients > 1) {
            status = "Connected (" + current.connectedClients + ")";
        } else {
            switch (current.phase) {
                case CHECKING:
                    status = "Checking ARUT client";
                    break;
                case INSTALLING:
                    status = "Installing client";
                    break;
                case STARTING:
                    status = "Starting client";
                    break;
                case RECONNECTING:
                    status = "Reconnecting";
                    break;
                default:
                    if (current.everConnected) {
                        status = "Disconnected (USB unplugged)";
                    } else {
                        status = "Waiting for device";
                    }
                    break;
            }
        }
        String line3 = String.format(Locale.US, "Status: %s", status);
        String line4 = String.format(
                Locale.US,
                "Uptime: %s | Port: %d | TCP: %d, UDP: %d",
                formatDuration(current.uptimeSecs),
                current.port,
                current.tcpOpen,
                current.udpOpen
        );
        String line5 = String.format(
                Locale.US,
                "Download: %s (%s packets) - %s",
                formatBytes(current.rxBytes),
                formatCount(current.rxPackets),
                formatMbps(dlBps)
        );
        String line6 = String.format(
                Locale.US,
                "Upload: %s (%s packets) - %s",
                formatBytes(current.txBytes),
                formatCount(current.txPackets),
                formatMbps(ulBps)
        );
        return new String[]{line1, line2, line3, line4, line5, line6};
    }

    public static String formatDuration(long secs) {
        long h = secs / SECS_PER_HOUR;
        long m = (secs % SECS_PER_HOUR) / SECS_PER_MINUTE;
        long s = secs % SECS_PER_MINUTE;
        return String.format(Locale.US, "%02d:%02d:%02d", h, m, s);
    }

    public static String formatMbps(double bytesPerSec) {
        double mbps = (bytesPerSec * BITS_PER_BYTE) / MEGA;
        return String.format(Locale.US, "%.1f Mbps", mbps);
    }

    public static String formatBytes(long bytes) {
        if (bytes < KILO) {
            return bytes + " B";
        }
        if (bytes < MEGA) {
            return String.format(Locale.US, "%.1f KB", bytes / KILO);
        }
        if (bytes < GIGA) {
            return String.format(Locale.US, "%.1f MB", bytes / MEGA);
        }
        if (bytes < TERA) {
            return String.format(Locale.US, "%.2f GB", bytes / GIGA);
        }
        return String.format(Locale.US, "%.2f TB", bytes / TERA);
    }

    public static String formatCount(long n) {
        return NumberFormat.getIntegerInstance(Locale.US).format(n);
    }
}
