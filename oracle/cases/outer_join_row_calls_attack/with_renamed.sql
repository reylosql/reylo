with w as (select id, customer_id, display_name from people) select o.id, p.pid from orders o left join w as p(pid, cid, dname) on p.cid = o.customer_id and p.pid > 100 where p.pg_typeof is not null
