# ARUT Developer Guide & Architecture Specification

Welcome to the **ARUT** developer documentation. This guide provides an in-depth architectural breakdown, protocol specification, and code-level reference for software engineers and contributors working on the ARUT codebase.

## Table of Contents

1. [Architectural Overview](#architectural-overview)
2. [End-to-End Tunnel & Dataflow](#end-to-end-tunnel--dataflow)
3. [Protocol & Wire Format Specification](#protocol--wire-format-specification)
4. [Android Client Architecture](#android-client-architecture)
5. [Host Relay Server Architecture](#host-relay-server-architecture)
   - [Reactor Pattern & Asynchronous I/O](#1-reactor-pattern--asynchronous-io)
   - [Memory Model & Zero-Copy Packet Slicing](#2-memory-model--zero-copy-packet-slicing)
   - [5-Tuple Routing Table](#3-5-tuple-routing-table)
   - [TCP Connection Management & Flow Control](#4-tcp-connection-management--flow-control)
   - [UDP Datagram Lifecycle](#5-udp-datagram-lifecycle)
6. [Java Relay vs. Rust Relay Implementation](#java-relay-vs-rust-relay-implementation)
7. [Building from Source & Development Workflow](#building-from-source--development-workflow)
8. [Testing, Static Analysis & Code Quality](#testing-static-analysis--code-quality)
9. [Debugging & Traffic Tracing](#debugging--traffic-tracing)

## Architectural Overview

ARUT enables **rootless reverse tethering** over ADB (Android Debug Bridge) for Android devices, routing the device's internet traffic through the host computer.

```text
+-------------------------------------------------------------------------------+
|                               ANDROID DEVICE                                  |
|                                                                               |
|  +--------------------+         +-------------------+                         |
|  | User Applications  |         |   System Stack    |                         |
|  +---------+----------+         +---------+---------+                         |
|            |                              |                                   |
|            +--------------+---------------+                                   |
|                           | (Raw IPv4 Packets)                                |
|                           v                                                   |
|                +--------------------+                                         |
|                | Android VpnService |  (Intercepts all Layer 3 traffic)       |
|                +----------+---------+                                         |
|                           | (tun0 interface)                                  |
|                           v                                                   |
|                +--------------------+                                         |
|                |   ArutService      |  (Client daemon)                        |
|                +----------+---------+                                         |
|                           | (LocalSocket via adb reverse)                 |
|                           v                                                   |
|                  localabstract:arut                                           |
+---------------------------+---------------------------------------------------+
                            |
                     (USB / ADB Tunnel)
                            |
+---------------------------v---------------------------------------------------+
|                     127.0.0.1:26074                                           |
|                     HOST COMPUTER                                             |
|                                                                               |
|                +--------------------+                                         |
|                | ARUT Relay Server  |  (Rust mio / Java NIO Relay)            |
|                +----------+---------+                                         |
|                           |                                                   |
|            +--------------+--------------+                                    |
|            | (L3 <-> L5 Translation)     | (Datagram Forwarding)              |
|            v                             v                                    |
|   +-----------------+           +-----------------+                           |
|   | Standard TCP    |           | Standard UDP    |                           |
|   | Sockets (POSIX) |           | Sockets (POSIX) |                           |
|   +--------+--------+           +--------+--------+                           |
|            |                             |                                    |
|            +--------------+--------------+                                    |
|                           |                                                   |
|                           v                                                   |
|                +--------------------+                                         |
|                | Host Internet / WAN|                                         |
|                +--------------------+                                         |
+-------------------------------------------------------------------------------+
```

### Key Design Pillars
1. **Zero Root Privilege:** No root access required on either Android or host computer.
2. **Layer 3 to Layer 5 Translation:** The host relay operates as a lightweight User-Space NAT (Port-Restricted Cone NAT), converting raw IP packets from the Android device into standard unprivileged POSIX Berkeley sockets on the host.
3. **Lossless Backpressure (Flow Control):** The relay utilizes the TCP window mechanism to guarantee zero packet loss from network to device without maintaining redundant retransmission buffers.

## End-to-End Tunnel & Dataflow

### 1. Tunnel Initialization Sequence

```mermaid
sequenceDiagram
    autonumber
    participant Host as Host (ARUT CLI / Relay)
    participant ADB as ADB Server / Daemon
    participant Android as Android (ArutService)
    participant VPN as Linux TUN Device (/dev/tun)

    Host->>ADB: adb reverse localabstract:arut tcp:26074
    Host->>ADB: adb shell am start -a com.tkno.arut.START -n com.tkno.arut/.ArutActivity
    Host->>Host: Start Relay Server (Listening on 127.0.0.1:26074)
    
    Android->>VPN: VpnService.Builder.establish() -> returns tun FD
    Android->>ADB: Connect LocalSocket to localabstract:arut (Redirected to tcp:26074)
    ADB->>Host: Accept incoming client socket
    Host->>Android: Send 32-bit Client ID Handshake (Integer ID)
    
    Note over Host,Android: Tunnel active and ready for packet exchange
```

### 2. Packet Processing Dataflow

```mermaid
flowchart TD
    App[Android Apps / OS] -->|Layer 3 IPv4 Packet| Tun[VpnService tun0 Interface]
    Tun -->|Read raw IPv4 bytes| Forwarder[Forwarder / PersistentRelayTunnel]
    Forwarder -->|Raw IPv4 stream over LocalSocket| AdbPipe[ADB Tunnel localabstract:arut to :26074]
    AdbPipe -->|Receive IPv4 stream| HostRelay[Host Relay Server]
    
    HostRelay --> Router{5-Tuple Router}
    Router -->|Protocol == TCP| TCPConn[TcpConnection Handler]
    Router -->|Protocol == UDP| UDPConn[UdpConnection Handler]
    
    TCPConn -->|Strip L3/L4 & Stream Payload| HostSocketTCP[Host TCP Socket]
    UDPConn -->|Extract Datagram Payload| HostSocketUDP[Host UDP Socket]
    
    HostSocketTCP -->|Standard TCP/IP| WAN[Target Internet Server]
    HostSocketUDP -->|Standard UDP Datagram| WAN
```

## Protocol & Wire Format Specification

All communication between the Android client and the host relay server takes place over a dedicated, persistent TCP connection forwarded via `adb reverse localabstract:arut tcp:26074`.

### 1. Connection Handshake
Upon successful TCP connection establishment:
1. The relay server generates a unique **32-bit integer Client ID** (`uint32` in big-endian network byte order).
2. The relay writes this 4-byte identifier to the TCP stream.
3. The Android client reads the 4-byte ID. If the read completes successfully, the connection is validated and traffic routing begins.

### 2. Packet Framing Protocol
No extra framing header is added on top of IPv4 packets. Both the Android client and the host relay send **raw IPv4 packets** directly over the byte stream and recover packet boundaries from the IPv4 header itself (`version` nibble = `4` at offset `0`, and 16-bit big-endian `Total Length` field at offset `2`):

```text
+-----------------------------------------------------------------------+
|                       Raw IPv4 Packet (N Bytes)                       |
+-----------------------------------------------------------------------+
|  Version=4 (4b) | IHL | ... | Total Length (2B, offset 2) | ... | Data|
+-----------------------------------------------------------------------+
```

- **Total Length Field:** 16-bit unsigned integer at offset 2 inside the IPv4 header (`0x0014` to `0xFFFF`), representing the total size of the IPv4 packet in bytes.
- **IPv6 Handling:** Android may emit link-local IPv6 packets on `tun0`; `Forwarder` ignores IPv6 packets because ARUT relays IPv4 only.
- **Maximum Transmission Unit (MTU):** Default is set to **16384 bytes** (`0x4000`, `ArutService.MTU`), well within the 65535-byte IPv4 limit.

### 3. Checksum Algorithm
When forging IP and TCP/UDP response packets to the Android client, standard 16-bit one's complement checksums are computed over:
- **IPv4 Header:** Computed over the 20+ byte IPv4 header fields.
- **UDP / TCP Header:** Computed over the transport header + payload + IPv4 pseudo-header (`Source IP`, `Destination IP`, `Zero`, `Protocol`, `TCP/UDP Length`).

## Android Client Architecture

The Android application source resides under [`application/app/src/main/java/com/tkno/arut/`](../application/app/src/main/java/com/tkno/arut/).

### Class Responsibilities

| Class | Source File | Purpose & Functionality |
| :--- | :--- | :--- |
| [`ArutService`](../application/app/src/main/java/com/tkno/arut/ArutService.java) | `ArutService.java` | Extends `android.net.VpnService`. Configures `tun0` (`10.0.0.2/32`, `MTU = 0x4000` / 16384, `0.0.0.0/0` default route, `8.8.8.8` default DNS, `setMetered(false)` on API 29+), and manages the foreground service lifecycle. |
| [`ArutActivity`](../application/app/src/main/java/com/tkno/arut/ArutActivity.java) | `ArutActivity.java` | Transparent activity receiving Intent actions (`START`, `STOP`) via `adb shell am start -n com.tkno.arut/.ArutActivity`, and requesting user VPN consent via `VpnService.prepare()` when needed. |
| [`Forwarder`](../application/app/src/main/java/com/tkno/arut/Forwarder.java) | `Forwarder.java` | Runs the two blocking forwarding threads between `tun0` and `PersistentRelayTunnel`, ignoring IPv6 packets on device-to-tunnel reads. |
| [`PersistentRelayTunnel`](../application/app/src/main/java/com/tkno/arut/PersistentRelayTunnel.java) | `PersistentRelayTunnel.java` | Resilient `Tunnel` wrapper delegating connection management and retries to `RelayTunnelProvider`. |
| [`RelayTunnelProvider`](../application/app/src/main/java/com/tkno/arut/RelayTunnelProvider.java) | `RelayTunnelProvider.java` | Opens `RelayTunnel` connections on demand and retries every `2000 ms` on failure. |
| [`RelayTunnel`](../application/app/src/main/java/com/tkno/arut/RelayTunnel.java) | `RelayTunnel.java` | Connects a `LocalSocket` to `localabstract:arut`, reads the 4-byte client ID handshake, and reads/writes raw IPv4 packets. |
| [`IPPacketOutputStream`](../application/app/src/main/java/com/tkno/arut/IPPacketOutputStream.java) | `IPPacketOutputStream.java` | Parses the incoming byte stream using each IPv4 header's version nibble and 16-bit `Total Length` field (offset 2), writing complete IPv4 packets to `tun0`. |
| [`VpnConfiguration`](../application/app/src/main/java/com/tkno/arut/VpnConfiguration.java) | `VpnConfiguration.java` | `Parcelable` data model holding configured `dnsServers` and `routes`. |

## Host Relay Server Architecture

The relay server acts as an unprivileged, user-space virtual router and NAT. It is implemented in two parallel implementations:
- **Java Relay:** [`relay/java/src/main/java/com/tkno/arut/`](../relay/java/src/main/java/com/tkno/arut/) (Java 17+ NIO, live stats in `RelayStats.java`)
- **Rust Relay:** [`relay/rust/src/relay/`](../relay/rust/src/relay/) (Rust 2021 `mio 1.2.6`, live stats in `stats.rs`)

### 1. Reactor Pattern & Asynchronous I/O

The server uses a **single-threaded Reactor Pattern** powered by non-blocking event demultiplexing (`java.nio.channels.Selector` in Java and `mio::Poll` in Rust).

```text
                         +-------------------+
                         | Event Loop (Poll) |
                         +---------+---------+
                                   |
         +-------------------------+-------------------------+
         |                         |                         |
         v                         v                         v
+-----------------+       +-----------------+       +-----------------+
|  Server Socket  |       | Client Tunnels  |       | Remote Sockets  |
| (Listening on   |       | (ADB streams    |       | (TCP & UDP      |
|  port 26074)    |       |  from devices)  |       |  to Internet)   |
+-----------------+       +-----------------+       +-----------------+
```

- **Zero Locking Overhead:** Because all socket channels, packet buffers, and routing state machines execute on a single event-loop thread, no mutexes, thread synchronization, or lock contention occur.
- **Massive Concurrency:** Hundreds of active TCP and UDP streams can be multiplexed simultaneously with minimal CPU utilization.

### 2. Memory Model & Zero-Copy Packet Slicing

To achieve maximum throughput:
- **Java Relay:** Employs direct `java.nio.ByteBuffer` slices. `IPv4Header`, `TCPHeader`, and `UDPHeader` point directly to offsets within the shared buffer without allocating intermediary byte arrays.
- **Rust Relay:** Utilizes Rust's ownership and lifetime system. `Ipv4Header<'a>` and `TransportHeader<'a>` are borrowed view structures pointing directly to the contiguous packet buffer memory (`&[u8]` and `&mut [u8]`), achieving true zero-allocation packet inspection.

### 3. 5-Tuple Routing Table

Each connected Android client maintains an isolated `Router` table. Outgoing packets are matched against a 5-tuple hash key (`ConnectionId`):

$$\text{ConnectionId} = \langle \text{Protocol}, \text{Source IP}, \text{Source Port}, \text{Destination IP}, \text{Destination Port} \rangle$$

```mermaid
classDiagram
    class ConnectionId {
        +Protocol protocol (TCP/UDP)
        +IPv4Address sourceIp
        +uint16 sourcePort
        +IPv4Address destinationIp
        +uint16 destinationPort
        +hashCode()
        +equals()
    }
    
    class Router {
        -Map~ConnectionId, Connection~ connectionTable
        +sendToNetwork(IPv4Packet packet)
        +cleanExpiredConnections()
    }
    
    class Connection {
        <<abstract>>
        +disconnect()
        +isExpired()
    }
    
    class TcpConnection {
        -TcpStream socket
        -TcpState state
        +processPacket(IPv4Packet packet)
    }
    
    class UdpConnection {
        -UdpSocket socket
        -Instant lastActivity
        +processPacket(IPv4Packet packet)
    }

    Router "1" o-- "*" Connection
    Connection <|-- TcpConnection
    Connection <|-- UdpConnection
    Connection --> ConnectionId
```

### 4. TCP Connection Management & Flow Control

Managing user-space TCP connections without root privileges requires mimicking the TCP state machine while offloading reliability to the kernel:

#### The Lossless Backpressure Guarantee
- **Device-to-Network:** Any packet dropped by the relay is safely handled because the Android kernel's TCP stack will automatically retransmit it according to standard TCP congestion control.
- **Network-to-Device:** Once the host relay receives bytes from a remote internet TCP socket, it **must not drop them**.
- **Dynamic Interest Management (`interestOps` / `mio::Interest`):**
  - When the client's write buffer reaches capacity, the relay removes `OP_READ` (or `Readable` interest) from the remote TCP socket.
  - This halts reading from the remote socket at the OS socket buffer level, which triggers TCP Window scaling / zero-window probes to the remote server.
  - When the Android client drains the buffer, `OP_READ` is re-enabled, resuming download dataflow.

```text
[Remote Server] ---> (OS Socket Buffer) -X (Relay OP_READ disabled) ---> [Client Buffer Full]
                            ^
                            | (TCP Zero-Window / Backpressure pauses remote server)
```

### 5. UDP Datagram Lifecycle
- UDP is connectionless. Upon receiving the first UDP packet for a given `ConnectionId`, the relay instantiates a `UdpConnection`, binds a local UDP socket, and forwards datagram payloads.
- **Preserved Boundaries:** Datagram packet lengths are strictly preserved 1:1.
- **Garbage Collection:** The event selector runs an idle-cleanup check once every 60 seconds. Any UDP connection with no traffic for $> 2\text{ minutes}$ is pruned and its socket closed.

## Java Relay vs. Rust Relay Implementation

Both implementations share identical protocol rules, socket management semantics, and CLI interfaces.

| Metric / Dimension | Java Relay (`relay/java/`) | Rust Relay (`relay/rust/`) |
| :--- | :--- | :--- |
| **Language & Toolchain** | Java 17+ (Android client uses JDK 21) / Gradle 9.9.4 | Rust 2021 / Cargo (`mio 1.2.6`) |
| **Binary Output** | Portable `arut.jar` (JVM Bytecode) | Native standalone binary (`arut.exe`, `arut`) |
| **Runtime Dependency** | Requires JRE / JDK 17+ | **None** (No Rust or Java required; uses standard OS libraries, e.g. VC++ runtime on Windows) |
| **Idle Memory Footprint** | $\approx 35\text{ MB} - 55\text{ MB}$ (JVM overhead) | $\approx 4\text{ MB} - 6\text{ MB}$ RSS |
| **I/O Subsystem** | `java.nio.channels.Selector` | `mio::Poll` (epoll on Linux, kqueue on macOS, IOCP/wevent on Windows) |
| **Packet Memory Model** | Direct `ByteBuffer` views | Zero-copy lifetime-bound slices (`&'a [u8]`) |
| **Platform Target** | Universal (All OSes) | OS-Native (Windows x86_64, Linux x86_64, macOS x86_64/arm64) |

## Building from Source & Development Workflow

### 1. Workspace Prerequisites
- **JDK 21** (required to build the Android client; also covers building and running the Java 17+ relay)
- **Android SDK** (`compileSdk 37`, `targetSdk 36`, `minSdk 24`, Build-Tools `36.0.0`)
- **Rust Toolchain** (`rustup` / `cargo`; current `stats.rs` uses `AtomicUsize::try_update`, built here with Rust `1.101.0`)

### 2. Standard Build Commands

#### Complete Multi-Platform Distribution Build
To compile the Android client APK, Java relay JAR, and Rust native binary, and package all versioned distribution bundles into `dist/`:

- **On Windows:**
  ```cmd
  build-dist.cmd
  ```
- **On Linux / macOS:**
  ```bash
  chmod +x build-dist.sh
  ./build-dist.sh
  ```

#### Component-Specific Compilation

- **Android Client APK (`application/`):**
  ```bash
  cd application
  ./gradlew assembleRelease
  ```
  *(Generates `application/app/build/outputs/apk/release/arut-release.apk`; falls back to debug signing unless release signing is configured or `REQUIRE_RELEASE_SIGNING=1` is set)*

- **Java Relay Server (`relay/java/`):**
  ```bash
  cd relay/java
  ../../application/gradlew assembleRelease
  ```
  *(Generates `relay/java/build/libs/arut.jar`)*

- **Rust Native Relay Server (`relay/rust/`):**
  ```bash
  cd relay/rust
  cargo build --release
  ```
  *(Generates `relay/rust/target/release/arut` or `arut.exe`)*

## Testing, Static Analysis & Code Quality

### 1. Unit & Integration Testing

#### Java Test Suite
```bash
cd relay/java
../../application/gradlew test
```

#### Rust Test Suite
```bash
cd relay/rust
cargo test
```

### 2. Static Analysis & Linter Gates

#### Java Checkstyle Verification
```bash
cd relay/java
../../application/gradlew checkstyleMain checkstyleTest
```
*(Rules configured in `application/config/checkstyle/checkstyle.xml`)*

#### Rust Clippy & Formatting
```bash
cd relay/rust
cargo fmt --check
cargo clippy -- -D warnings
```

## Debugging & Traffic Tracing

### 1. Enabling Verbose Runtime Logs

Neither relay uses `RUST_LOG` or `java.util.logging.config.file`. Both use the global `-v` / `--verbose` flag to switch to `DEBUG` logging and disable the pinned live status display:

- **Rust Relay Server:**
  ```bash
  # Windows CMD
  arut -v run

  # Linux / macOS
  ./arut -v run
  ```

- **Java Relay Server:**
  ```bash
  java -jar arut.jar -v run
  ```
  *(On Windows, set `ARUT_ANSI=1` to force ANSI live status output when `-v` is not enabled; launcher scripts set this automatically.)*

### 2. Inspecting Device-Side Traffic with Wireshark

To capture and analyze packets passing through the ARUT reverse tethering tunnel:

1. **Verify Reverse Port Forwarding:**
   ```bash
   adb reverse --list
   ```
   *(Expected mapping: `<transport> localabstract:arut tcp:26074`, e.g. `host-15 localabstract:arut tcp:26074`)*
2. **Capture Android VPN Interface with `tcpdump` (if rooted/emulated):**
   ```bash
   adb shell tcpdump -i any -w /sdcard/arut_traffic.pcap
   adb pull /sdcard/arut_traffic.pcap .
   wireshark arut_traffic.pcap
   ```
