with a as (select agent_id, coalesce(sum(rx_bytes), 0)::bigint as rx from stats group by agent_id), b as (select agent_id from stats) select rx, a.rx as q from a join b on a.agent_id = b.agent_id
