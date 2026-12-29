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

import org.junit.Assert;
import org.junit.Test;

public class RelayStatsTest {

    private static final int TEST_PORT = 26074;
    private static final int MAX_LINE_LEN = 80;
    private static final long CURR_RX = 4_420_000L;
    private static final long CURR_TX = 980_000L;
    private static final long CURR_RX_PKTS = 68_634L;
    private static final long CURR_TX_PKTS = 66_071L;
    private static final int CURR_TCP = 6;
    private static final int CURR_UDP = 4;
    private static final int LINE_UPTIME = 3;
    private static final int LINE_DOWNLOAD = 4;
    private static final int LINE_UPLOAD = 5;
    private static final long CURR_UPTIME = 66L;
    private static final double DL_SPEED = 3_420_000.0;
    private static final double UL_SPEED = 480_000.0;

    @Test
    public void testFormatLinesWithFullWordsAndDetailsAbove() {
        RelayStats.Snapshot curr = RelayStats.Snapshot.builder()
                .port(TEST_PORT).rxBytes(CURR_RX).txBytes(CURR_TX)
                .rxPackets(CURR_RX_PKTS).txPackets(CURR_TX_PKTS)
                .tcpOpen(CURR_TCP).udpOpen(CURR_UDP)
                .connectedClients(1).everConnected(true).phase(RelayStats.StatusPhase.IDLE)
                .device("R9HN604R2VJ").uptimeSecs(CURR_UPTIME).build();

        String[] lines = RelayStats.formatLines("0.1.0-beta", curr, DL_SPEED, UL_SPEED);
        Assert.assertEquals("ARUT v0.1.0-beta", lines[0]);
        Assert.assertEquals("Device: R9HN604R2VJ", lines[1]);
        Assert.assertEquals("Status: Connected", lines[2]);
        Assert.assertEquals("Uptime: 00:01:06 | Port: 26074 | TCP: 6, UDP: 4", lines[LINE_UPTIME]);
        Assert.assertEquals("Download: 4.4 MB (68,634 packets) - 27.4 Mbps", lines[LINE_DOWNLOAD]);
        Assert.assertEquals("Upload: 980.0 KB (66,071 packets) - 3.8 Mbps", lines[LINE_UPLOAD]);
        for (String line : lines) {
            Assert.assertTrue("Line too long: " + line, line.length() < MAX_LINE_LEN);
        }
    }

    @Test
    public void testCountersDoNotUnderflow() {
        RelayStats stats = new RelayStats(TEST_PORT);
        stats.decTcp();
        stats.decUdp();
        stats.clientDisconnected();
        RelayStats.Snapshot snap = stats.snapshot();
        Assert.assertEquals(0, snap.getTcpOpen());
        Assert.assertEquals(0, snap.getUdpOpen());
        Assert.assertEquals(0, snap.getConnectedClients());
    }

    @Test
    public void testDisconnectedAndPhaseLinesUnder80Cols() {
        for (RelayStats.StatusPhase phase : RelayStats.StatusPhase.values()) {
            RelayStats.Snapshot snap = RelayStats.Snapshot.builder()
                    .port(TEST_PORT).rxBytes(CURR_RX).txBytes(CURR_TX)
                    .rxPackets(CURR_RX_PKTS).txPackets(CURR_TX_PKTS)
                    .tcpOpen(0).udpOpen(0)
                    .connectedClients(0).everConnected(true).phase(phase)
                    .device("R9HN604R2VJ").uptimeSecs(0L).build();
            String[] lines = RelayStats.formatLines("0.1.0-beta", snap, 0.0, 0.0);
            if (phase == RelayStats.StatusPhase.IDLE) {
                Assert.assertTrue(lines[2].contains("Disconnected"));
            }
            for (String line : lines) {
                Assert.assertTrue("Line too long: " + line, line.length() < MAX_LINE_LEN);
            }
        }

        RelayStats.Snapshot connectedStarting = RelayStats.Snapshot.builder()
                .port(TEST_PORT).rxBytes(CURR_RX).txBytes(CURR_TX)
                .rxPackets(CURR_RX_PKTS).txPackets(CURR_TX_PKTS)
                .tcpOpen(0).udpOpen(0)
                .connectedClients(1).everConnected(true).phase(RelayStats.StatusPhase.STARTING)
                .device("R9HN604R2VJ").uptimeSecs(0L).build();
        String[] cl = RelayStats.formatLines("0.1.0-beta", connectedStarting, 0.0, 0.0);
        Assert.assertEquals("Status: Connected", cl[2]);
    }
}
