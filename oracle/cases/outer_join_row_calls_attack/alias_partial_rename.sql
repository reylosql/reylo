select o.id, p.pid from orders o left join people as p(pid) on p.customer_id = o.customer_id and p.pid > 100 where p.display_name is not null
