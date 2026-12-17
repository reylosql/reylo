select o.id, p.pid from people as p(pid, cid, dname) right join orders o on p.cid = o.customer_id and p.pid > 100 where p.display_name is not null
