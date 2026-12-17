with x as (select o.id, p.pid from orders o left join people as p(pid, cid, dname) on p.cid = o.customer_id and p.pid > 100 where p.display_name is not null) select id, pid from x
