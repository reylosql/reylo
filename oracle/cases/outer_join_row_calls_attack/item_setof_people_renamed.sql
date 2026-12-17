select o.id, p.pid from orders o left join lateral people_of(o.customer_id) as p(pid, cid, dname) on p.pid > 100 where p.display_name is not null
