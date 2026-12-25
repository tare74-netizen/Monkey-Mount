# Centralized Monitoring and Control

Status: Accepted
Date: 2026-12-25
Target: Monkey Network Server 5.0.0-dev

## Architecture

PS5 executes and measures.
Server 5 displays, analyzes, manages and optimizes.

Server 5 is the primary performance monitoring and
configuration interface.

Avoid duplicate monitoring engines, performance dashboards
and tuning panels on PS5.

## Measurement ownership

Server-native measurements:

- DATA network throughput
- Network connections
- Server storage throughput
- Server cache usage and cache hits
- Server read queues
- Server CPU and memory usage

PS5-native measurements delivered through CONTROL:

- USB read throughput and latency
- SSD read throughput and latency
- Client-observed LAN read latency
- Client-observed LAN throughput where diagnostically useful
- PS5 cache usage and cache hits
- PS5 read queues
- Read source and completion events
- Reader activity and concurrency
- SSD Assist usage and hits
- Read errors and dropped telemetry events

Prefer existing measurement markers and interfaces.
Do not duplicate counters unnecessarily.

Server-side network throughput and client-observed read
performance are distinct measurements.

## PS5 responsibilities

Retain:

- Existing measurement markers and counters
- Asynchronous telemetry transport
- Runtime configuration interfaces
- Local configuration application
- Storage and network read engines
- Local defaults and offline operation
- Essential local user operations

Avoid unnecessary local performance graphs, speed meters
and duplicate tuning panels.

Measurement collection must not depend on a local
performance dashboard being open or enabled.

Do not remove existing measurement functionality when
simplifying the PS5 user interface.

## Server responsibilities

- Centralized LIVE MONITOR
- Performance graphs and diagnostics
- Runtime configuration management
- LEARN and DEEP LEARN analysis
- Persistent learning history
- SSD Assist map generation
- Future Auto Tune analysis
- Configuration recommendations and control

LIVE MONITOR and persistent learning are independent
functional concerns.

## Transport and isolation

DATA: TCP 18773
Dashboard: TCP 18774
CONTROL: TCP 18775

DATA remains the primary service.

CONTROL operates independently with bounded queues and
separate connection limits.

PS5 read operations must never wait for telemetry transport,
CONTROL acknowledgements or server-side analysis.

Drop telemetry rather than delay DATA operations.

CONTROL failure must not interrupt normal read operations.

Preserve existing BNP2 compatibility and required OP9
acknowledgements.

Do not transmit continuous analysis results back to PS5
unless required by an implemented control operation.

## Development requirements

- Inspect existing interfaces before adding new markers.
- Use server-native counters wherever appropriate.
- Verify PS5 telemetry semantics against actual client code.
- Verify remote configuration interfaces before relying on them.
- Preserve offline and local fallback behavior.
- Keep DATA-path changes outside telemetry development.
- Validate real console behavior before claiming compatibility.
- Do not import unrelated server implementations.

## Implementation status

This document records the accepted architectural direction.

It does not assert that every listed measurement,
remote configuration interface or GUI feature is implemented.

PS5 runtime compatibility and physical network performance
remain subject to console verification.
