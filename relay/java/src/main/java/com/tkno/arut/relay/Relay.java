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
import java.nio.channels.SelectionKey;
import java.nio.channels.Selector;
import java.util.Set;

public class Relay {

    private static final String TAG = Relay.class.getSimpleName();

    private static final int CLEANING_INTERVAL = 60 * 1000;
    private static final long STATS_TICK_INTERVAL_MS = 250L;

    private final int port;
    private final RelayStats stats;
    private final Runnable onTick;

    public Relay(int port) {
        this(port, new RelayStats(port), null);
    }

    public Relay(int port, RelayStats stats, Runnable onTick) {
        this.port = port;
        this.stats = stats;
        this.onTick = onTick;
    }

    public void run() throws IOException {
        Selector selector = Selector.open();

        // will register the socket on the selector
        TunnelServer tunnelServer = new TunnelServer(port, selector, stats);

        Log.i(TAG, "Relay server started");

        long now = System.currentTimeMillis();
        long nextCleaningDeadline = now + UDPConnection.IDLE_TIMEOUT;
        long nextStatsTick = now;
        if (onTick != null) {
            onTick.run();
            nextStatsTick = now + STATS_TICK_INTERVAL_MS;
        }
        while (true) {
            now = System.currentTimeMillis();
            long timeout = Math.max(0, nextCleaningDeadline - now);
            if (onTick != null) {
                timeout = Math.min(timeout, Math.max(0, nextStatsTick - now));
            }
            selector.select(timeout);
            Set<SelectionKey> selectedKeys = selector.selectedKeys();

            now = System.currentTimeMillis();
            if (now >= nextCleaningDeadline || (onTick == null && selectedKeys.isEmpty())) {
                tunnelServer.cleanUp();
                nextCleaningDeadline = now + CLEANING_INTERVAL;
            }

            for (SelectionKey selectedKey : selectedKeys) {
                SelectionHandler selectionHandler = (SelectionHandler) selectedKey.attachment();
                selectionHandler.onReady(selectedKey);
            }
            // by design, we handled everything
            selectedKeys.clear();

            if (onTick != null && System.currentTimeMillis() >= nextStatsTick) {
                onTick.run();
                nextStatsTick = System.currentTimeMillis() + STATS_TICK_INTERVAL_MS;
            }
        }
    }
}

