# rcc-utility

Admin tool for an rcc-server cluster: shows slot ownership, joins nodes, adds and removes replicas, and runs manual takeovers.

## Build

```bash
cargo build --release
```

The binary is `target/release/rcc-utility`.

## Usage

```
rcc-utility op=<op> [key=value ...] [flags]
```

| Op | Args | What it does |
|---|---|---|
| `slots` | `source=<ip>:<port>` | slot ranges per node |
| `slots_json` | `source=<ip>:<port>` | the same, as JSON |
| `join` | `source=<ip>:<port> target=<ip>:<port> slots=<slot\|start-end> [interactive]` | adds target as a master, moves the slots from source to it |
| `repl_of` | `source=<master_ip>:<port> target=<replica_ip>:<port>` | target becomes a replica of source |
| `repl_rem` | `source=<master_ip>:<port> target=<replica_ip>:<port>` | removes the replica |
| `takeover` | `replica=<ip>:<port>` | promotes the replica to master |
| `takeover_resume` | `master=<ip>:<port>` | the master resumes writes after a failed takeover |

- Every op takes an optional `token=<admin_token>`, the cluster token from the node's credentials file (`rcc` when the node has none).
- Use the data ports and the host exactly as `CLUSTER NODES` shows it.

## Check slots

```bash
rcc-utility op=slots source=192.168.31.70:6379
```
<details>
<summary>Sample output</summary>

```
3ef5648f-c03d-4bb7-8372-a17076a724a8 (192.168.31.70:6379) - 16384 slot(s): 0-16383
total: 16384 / 16384 slots assigned
```

</details>

```bash
rcc-utility op=slots_json source=192.168.31.70:6379
```
<details>
<summary>Sample output</summary>

```json
[
  {
    "slots": [{ "start": 0, "end": 16383 }],
    "node": {
      "id": "2737efb2-4c5b-4b8f-b967-f31e398131ca",
      "this_server": true,
      "role": "Master",
      "replicas": [],
      "stale_replicas": [],
      "address": { "host": "192.168.31.70", "port": 6379 },
      "sync_status": "Syncing"
    }
  }
]
```

</details>

## Join a node as a master

Adds the target to the cluster and moves `slots` (one slot or one range) from the source to it.

```bash
rcc-utility op=join source=192.168.31.70:6379 target=192.168.31.70:6380 slots=8192-16383
```

- The source must own all the given slots.
- A standalone target must be empty (FLUSHALL it first).
- `interactive` waits for Enter before each step.

<details>
<summary>Sample output</summary>

```
retrieved slot node details from 192.168.31.70:6379
generated slot node table
source node id: 3ef5648f-c03d-4bb7-8372-a17076a724a8
requested_slots
connected to target node
target node id: 2737efb2-4c5b-4b8f-b967-f31e398131ca
target node added to the cluster topology
slots 8192-16383: Done, 0 key(s) copied, 0 byte(s) queued
done: slots 8192-16383 moved from 192.168.31.70:6379 to 192.168.31.70:6380
```

</details>

![Join a node](/images/join_node.svg)

## Add / remove a replica

```bash
rcc-utility op=repl_of source=192.168.31.70:6379 target=192.168.31.70:7380
rcc-utility op=repl_rem source=192.168.31.70:6379 target=192.168.31.70:7380
```

- The master must own slots, and a standalone replica must be empty.
- Replicas serve reads. Writes on a replica get MOVED to the master.

<details>
<summary>Sample output</summary>

```
replica 192.168.31.70:7380 accepted REPLICAOF - bootstrapping against master 3ef5648f-c03d-4bb7-8372-a17076a724a8 (192.168.31.70:6379) in the background
replicaof: 192.168.31.70:7380 is now replicating from 192.168.31.70:6379
```

</details>

![Adding a replica](/images/replica_add.svg)

![Removing a replica](/images/replica_remove.svg)

## Manual takeover

```bash
rcc-utility op=takeover replica=192.168.31.70:7380
rcc-utility op=takeover_resume master=192.168.31.70:6379
```

- `takeover` promotes the replica.
  - Master up: the master pauses writes, the replica catches up and is promoted, no acked write is lost.
  - Master down: runs the failover from that replica.
- `takeover_resume`: the replica died after the master paused, the master resumes its writes.
- Without a raft quorum, promotion waits for the voters to come back. Automatic failover runs without this tool.

<details>
<summary>Sample output</summary>

```
takeover: master 192.168.31.70:6379 paused client writes at offsets [1, 1, 1, 0, 0, 0, 0, 1]
takeover: 192.168.31.70:7380 caught up in 997.095µs
takeover: 192.168.31.70:7380 is the master, 192.168.31.70:6379 its replica
```

</details>

![Manual takeover](/images/takeover.svg)

![Resume after a failed takeover](/images/takeover_resume.svg)

## Trademarks

Redis is a registered trademark of Redis Ltd. Valkey is a trademark of the Linux Foundation. rcc-utility is not affiliated with, endorsed by or sponsored by either. The names are used only to describe protocol and client compatibility.
