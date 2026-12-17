select o.id, p.pid + 0 as pid, coalesce(p.cid, p.pid) as c from orders o left join people as p(pid, cid, dname) on p.cid = o.customer_id and p.pid > 100 where p.display_name is not null
