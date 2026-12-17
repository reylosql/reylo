select o.id, p.pid from orders o left join people as p(pid, cid, dname) on p.cid = o.customer_id and p.pid > 100 join customers c on c.label = p.display_name
