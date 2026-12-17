select o.id, x.pid from orders o left join lateral (select p.pid from people as p(pid, cid, dname)) x on x.pid = o.customer_id + 100 where x.pg_typeof is not null
