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

package com.tkno.arut;

import com.tkno.arut.relay.Log;

import java.io.EOFException;
import java.io.IOException;
import java.net.Inet4Address;
import java.net.InetSocketAddress;
import java.nio.ByteBuffer;
import java.nio.channels.ByteChannel;
import java.nio.channels.ReadableByteChannel;
import java.nio.channels.SocketChannel;
import java.nio.channels.WritableByteChannel;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.List;

public class AdbMonitor {

    public interface AdbDevicesCallback {
        void onNewDeviceConnected(String serial);

        default void onDeviceDisconnected(String serial) {
            // optional hook
        }
    }

    private static final String TAG = AdbMonitor.class.getSimpleName();
    private static final int ADBD_PORT = 5037;

    private static final String TRACK_DEVICES_REQUEST = "0012host:track-devices";
    private static final int BUFFER_SIZE = 4096;
    private static final int LENGTH_FIELD_SIZE = 4;
    private static final int OKAY_SIZE = 4;
    private static final long RETRY_DELAY_ADB_DAEMON_OK = 1000;
    private static final long RETRY_DELAY_ADB_DAEMON_KO = 5000;

    private List<String> connectedDevices = new ArrayList<>();

    private final String adbPath;
    private final AdbDevicesCallback callback;

    private final byte[] buffer = new byte[BUFFER_SIZE];
    private final ByteBuffer socketBuffer = ByteBuffer.allocate(BUFFER_SIZE);

    public AdbMonitor(AdbDevicesCallback callback) {
        this("adb", callback);
    }

    public AdbMonitor(String adbPath, AdbDevicesCallback callback) {
        this.adbPath = adbPath;
        this.callback = callback;
    }

    public void monitor() {
        while (true) {
            try {
                trackDevices();
            } catch (Exception e) {
                Log.e(TAG, "Failed to monitor adb devices", e);
                for (String serial : connectedDevices) {
                    callback.onDeviceDisconnected(serial);
                }
                connectedDevices.clear();
                repairAdbDaemon();
            }
        }
    }

    private void trackDevices() throws IOException {
        SocketChannel socketChannel = SocketChannel.open();
        try {
            socketChannel.connect(new InetSocketAddress(Inet4Address.getLoopbackAddress(), ADBD_PORT));
            trackDevicesOnChannel(socketChannel);
        } finally {
            socketChannel.close();
        }
    }

    private void trackDevicesOnChannel(ByteChannel channel) throws IOException {
        socketBuffer.clear();
        writeRequest(channel, TRACK_DEVICES_REQUEST);
        // the daemon initially sends "OKAY" if it understands the request
        if (!consumeOkay(channel)) {
            return;
        }
        while (true) {
            String packet = nextPacket(channel);
            handlePacket(packet);
        }
    }

    private static void writeRequest(WritableByteChannel channel, String request) throws IOException {
        ByteBuffer requestBuffer = ByteBuffer.wrap(request.getBytes(StandardCharsets.US_ASCII));
        channel.write(requestBuffer);
    }

    private boolean consumeOkay(ReadableByteChannel channel) throws IOException {
        while (channel.read(socketBuffer) != -1) {
            if (socketBuffer.position() < OKAY_SIZE) {
                // not enough data
                continue;
            }
            socketBuffer.flip();
            socketBuffer.get(buffer, 0, OKAY_SIZE);
            socketBuffer.compact();
            socketBuffer.flip();
            String text = new String(buffer, 0, OKAY_SIZE, StandardCharsets.US_ASCII);
            return "OKAY".equals(text);
        }
        return false;
    }

    private String nextPacket(ReadableByteChannel channel) throws IOException {
        String packet;
        while ((packet = readPacket(socketBuffer)) == null) {
            // need more data
            fillBufferFrom(channel);
        }
        return packet;
    }

    private void fillBufferFrom(ReadableByteChannel channel) throws IOException {
        socketBuffer.compact();
        if (channel.read(socketBuffer) == -1) {
            throw new EOFException("ADB daemon closed the track-devices connexion");
        }
        socketBuffer.flip();
    }

    static String readPacket(ByteBuffer input) {
        if (input.remaining() < LENGTH_FIELD_SIZE) {
            return null;
        }
        int startPosition = input.position();
        byte[] tmp = new byte[BUFFER_SIZE];
        input.get(tmp, 0, LENGTH_FIELD_SIZE);
        int length = parseLength(tmp);
        if (length > BUFFER_SIZE - LENGTH_FIELD_SIZE) {
            throw new IllegalArgumentException("Packet size should not be that big: " + length);
        }
        if (input.remaining() < length) {
            // not enough data
            input.position(startPosition);
            return null;
        }
        input.get(tmp, 0, length);
        return new String(tmp, 0, length, StandardCharsets.UTF_8);
    }

    void handlePacket(String packet) {
        List<String> currentConnectedDevices = parseConnectedDevices(packet);
        for (String serial : connectedDevices) {
            if (!currentConnectedDevices.contains(serial)) {
                callback.onDeviceDisconnected(serial);
            }
        }
        for (String serial : currentConnectedDevices) {
            if (!connectedDevices.contains(serial)) {
                callback.onNewDeviceConnected(serial);
            }
        }
        connectedDevices = currentConnectedDevices;
    }

    private static List<String> parseConnectedDevices(String packet) {
        List<String> list = new ArrayList<>();
        for (String line : packet.split("\\n")) {
            String[] tokens = line.split("\\s+");
            if (tokens.length == 2) {
                String state = tokens[1];
                if ("device".equals(state)) {
                    String serial = tokens[0];
                    list.add(serial);
                }
            }
        }
        return list;
    }

    @SuppressWarnings("checkstyle:MagicNumber")
    private static int parseLength(byte[] data) {
        if (data.length < LENGTH_FIELD_SIZE) {
            throw new IllegalArgumentException("Length field must be at least 4 bytes length");
        }
        int result = 0;
        for (int i = 0; i < LENGTH_FIELD_SIZE; ++i) {
            char c = (char) data[i];
            result = (result << 4) + Character.digit(c, 0x10);
        }
        return result;
    }

    private void repairAdbDaemon() {
        if (startAdbDaemon()) {
            sleep(RETRY_DELAY_ADB_DAEMON_OK);
        } else {
            sleep(RETRY_DELAY_ADB_DAEMON_KO);
        }
    }

    private boolean startAdbDaemon() {
        Log.i(TAG, "Restarting adb daemon");
        try {
            Process process = new ProcessBuilder(adbPath, "start-server")
                    .redirectOutput(ProcessBuilder.Redirect.INHERIT)
                    .redirectError(ProcessBuilder.Redirect.INHERIT).start();
            int exitCode = process.waitFor();
            if (exitCode != 0) {
                Log.e(TAG, "Could not restart adb daemon (exited on error)");
                return false;
            }
            return true;
        } catch (InterruptedException | IOException e) {
            Log.e(TAG, "Could not restart adb daemon", e);
            return false;
        }
    }

    private static void sleep(long delay) {
        try {
            Thread.sleep(delay);
        } catch (InterruptedException e) {
            // should never happen
        }
    }
}

