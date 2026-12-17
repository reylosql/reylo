select o.id, p.pid from orders o left join (select * from people) as p(pid, cid, display_name) on p.cid = o.customer_id and p.pid > 100 where p.num_nonnulls >= 0
