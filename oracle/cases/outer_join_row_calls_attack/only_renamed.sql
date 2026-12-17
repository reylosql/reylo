select o.id, p.pid from orders o left join only people as p(pid, cid, dname) on p.cid = o.customer_id and p.pid > 100 where p.display_name is not null
