with a as (select coalesce(sum(rx), 0)::bigint as rx from agent_rows), b as (select coalesce(max(rx), 0)::bigint as top from agent_rows) select * from a, b
