select o.id, p.pid from orders o left join payments as p(pid, cid) on p.cid = o.customer_id and p.pid > 100 where p.label is not null
