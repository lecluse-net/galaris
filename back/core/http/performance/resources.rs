use std::{fmt::Write, time::Duration};

use sqlx::PgPool;
use tokio::{fs, time::timeout};

// Restrict to other client sessions of the same role and database. Never fetch SQL text.
const ACTIVITY: &str = "
    SELECT count(*) FILTER (WHERE state = 'active'),
           count(*) FILTER (WHERE state = 'active' AND query_start < statement_timestamp() - interval '1 second'),
           count(*) FILTER (WHERE wait_event_type = 'Lock'),
           count(*) FILTER (WHERE state LIKE 'idle in transaction%')
    FROM pg_catalog.pg_stat_activity
    WHERE datname = current_database() AND usename = current_user
      AND backend_type = 'client backend' AND pid <> pg_backend_pid()";

fn field(data: &str, name: &str) -> Option<u64> {
    data.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        if words.next()? != name {
            return None;
        }
        words.next()?.parse().ok()
    })
}

pub(super) async fn append(out: &mut String, pool: &PgPool) {
    // Limit the extra work even when the pool is under pressure.
    let query = sqlx::query_as::<_, (i64, i64, i64, i64)>(ACTIVITY).fetch_one(pool);
    let (activity, cpu, memory, io) = tokio::join!(
        timeout(Duration::from_millis(750), query),
        fs::read_to_string("/sys/fs/cgroup/cpu.stat"),
        fs::read_to_string("/sys/fs/cgroup/memory.current"),
        fs::read_to_string("/proc/self/io"),
    );
    let mut values = Vec::new();
    if let Ok(Ok((active, slow, blocked, idle))) = activity {
        values.extend([
            ("db_activity_available", 1.0, "gauge"),
            ("db_active", active as f64, "gauge"),
            ("db_slow", slow as f64, "gauge"),
            ("db_blocked", blocked as f64, "gauge"),
            ("db_idle_transaction", idle as f64, "gauge"),
        ]);
    } else {
        values.push(("db_activity_available", 0.0, "gauge"));
    }
    if let Ok(cpu) = cpu {
        if let Some(us) = field(&cpu, "usage_usec") {
            values.push(("container_cpu_seconds_total", us as f64 / 1e6, "counter"));
        }
        if let Some(us) = field(&cpu, "throttled_usec") {
            values.push(("container_throttled_seconds_total", us as f64 / 1e6, "counter"));
        }
    }
    if let Some(bytes) = memory.ok().and_then(|s| s.trim().parse::<u64>().ok()) {
        values.push(("container_memory_bytes", bytes as f64, "gauge"));
    }
    if let Ok(io) = io {
        if let Some(bytes) = field(&io, "read_bytes:") {
            values.push(("process_read_bytes_total", bytes as f64, "counter"));
        }
        if let Some(bytes) = field(&io, "write_bytes:") {
            values.push(("process_write_bytes_total", bytes as f64, "counter"));
        }
    }
    for (name, value, kind) in values {
        writeln!(out, "# TYPE galaris_{name} {kind}\ngalaris_{name} {value}").unwrap();
    }
}
